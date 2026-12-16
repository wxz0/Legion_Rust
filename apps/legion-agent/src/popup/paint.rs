use super::{Active, PopupAccent, PopupNotice, px};
use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{COLORREF, ERROR_SUCCESS, HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
    },
    w,
};

struct Object(HGDIOBJ);

impl Drop for Object {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { DeleteObject(self.0) };
        }
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

const fn bgra(r: u8, g: u8, b: u8) -> u32 {
    b as u32 | (g as u32) << 8 | (r as u32) << 16
}

pub(crate) fn rounded_rect_sdf(x: i32, y: i32, width: i32, height: i32, radius: f64) -> f64 {
    let hx = f64::from(width) * 0.5;
    let hy = f64::from(height) * 0.5;
    let r = radius.clamp(0.0, hx.min(hy));
    let px = (f64::from(x) + 0.5 - hx).abs();
    let py = (f64::from(y) + 0.5 - hy).abs();
    let qx = px - (hx - r);
    let qy = py - (hy - r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
pub(super) fn rounded_rect_alpha(x: i32, y: i32, width: i32, height: i32, radius: f64) -> u8 {
    let sdf = rounded_rect_sdf(x, y, width, height, radius);
    ((0.5 - sdf).clamp(0.0, 1.0) * 255.0).round() as u8
}

pub(super) fn premultiply_bgra(pixel: u32, alpha: u8) -> u32 {
    match alpha {
        0 => 0,
        255 => pixel | 0xFF00_0000,
        a => {
            let a = u32::from(a);
            let b = ((pixel & 0xFF) * a + 127) / 255;
            let g = (((pixel >> 8) & 0xFF) * a + 127) / 255;
            let r = (((pixel >> 16) & 0xFF) * a + 127) / 255;
            b | (g << 8) | (r << 16) | (a << 24)
        }
    }
}

fn blend_bgra(dst: u32, src: u32, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    let inv = 255 - a;
    let mix = |shift: u32| {
        let d = (dst >> shift) & 0xFF;
        let s = (src >> shift) & 0xFF;
        ((d * inv + s * a + 127) / 255) & 0xFF
    };
    mix(0) | (mix(8) << 8) | (mix(16) << 16)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ProgressBar {
    pub filled_px: i32,
    pub edge_alpha: u8,
}

pub(super) fn progress_bar(track_width: i32, remaining: f64) -> ProgressBar {
    if track_width <= 0 {
        return ProgressBar {
            filled_px: 0,
            edge_alpha: 0,
        };
    }
    let exact =
        (f64::from(track_width) * remaining.clamp(0.0, 1.0)).clamp(0.0, f64::from(track_width));
    let whole = exact.floor() as i32;
    if whole >= track_width {
        return ProgressBar {
            filled_px: track_width,
            edge_alpha: 0,
        };
    }
    let edge_alpha = ((exact - f64::from(whole)) * 255.0).round() as u8;
    if edge_alpha == 255 {
        ProgressBar {
            filled_px: whole + 1,
            edge_alpha: 0,
        }
    } else {
        ProgressBar {
            filled_px: whole,
            edge_alpha,
        }
    }
}

pub(super) fn blend_color(bg: COLORREF, fg: COLORREF, alpha: u8) -> COLORREF {
    let a = u32::from(alpha);
    let inv = 255 - a;
    let mix = |shift: u32| {
        let b = (bg >> shift) & 0xFF;
        let f = (fg >> shift) & 0xFF;
        ((b * inv + f * a + 127) / 255) as u8
    };
    rgb(mix(0), mix(8), mix(16))
}

struct Palette {
    background: COLORREF,
    primary: COLORREF,
    secondary: COLORREF,
    track: COLORREF,
    accent: COLORREF,
    border_bgra: u32,
    border_alpha: u8,
}

impl Palette {
    fn from_system(accent: PopupAccent) -> Self {
        let mut light = 1u32;
        let mut size = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut light as *mut u32).cast(),
                &mut size,
            )
        };
        if status == ERROR_SUCCESS && light == 0 {
            Self {
                background: rgb(28, 34, 45),
                primary: rgb(242, 246, 252),
                secondary: rgb(173, 187, 206),
                track: rgb(57, 66, 82),
                accent: match accent {
                    PopupAccent::Boost => rgb(74, 204, 245),
                    PopupAccent::BatteryLimited => rgb(255, 193, 91),
                    PopupAccent::Restored => rgb(88, 215, 157),
                },
                border_bgra: bgra(255, 255, 255),
                border_alpha: 30,
            }
        } else {
            Self {
                background: rgb(247, 250, 255),
                primary: rgb(20, 32, 49),
                secondary: rgb(64, 82, 108),
                track: rgb(218, 226, 238),
                accent: match accent {
                    PopupAccent::Boost => rgb(0, 118, 179),
                    PopupAccent::BatteryLimited => rgb(169, 95, 0),
                    PopupAccent::Restored => rgb(0, 131, 85),
                },
                border_bgra: bgra(20, 32, 49),
                border_alpha: 26,
            }
        }
    }
}

struct Line {
    text: Vec<u16>,
    font: Object,
    rect: RECT,
}

impl Line {
    fn new(text: String, rect: RECT, size: i32, bold: bool) -> Self {
        // Prefer a CJK UI face for localized notices and Segoe UI for Latin text.
        let face = if text.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) {
            w!("Microsoft YaHei UI")
        } else {
            w!("Segoe UI")
        };
        let font = Object(unsafe {
            CreateFontW(
                -size,
                0,
                0,
                0,
                if bold { FW_BOLD } else { FW_NORMAL } as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                0,
                face,
            )
        });
        // Cap the display input, avoid splitting UTF-16 surrogate pairs, and NUL-terminate
        // non-empty buffers so Win32 DrawTextW never receives an empty Vec's dangling pointer.
        let mut text: Vec<u16> = text
            .chars()
            .take(512)
            .collect::<String>()
            .encode_utf16()
            .collect();
        if !text.is_empty() {
            text.push(0);
        }
        Self { text, font, rect }
    }

    fn text_len(&self) -> i32 {
        self.text.len().saturating_sub(1) as i32
    }

    fn draw(&self, dc: HDC, color: COLORREF) {
        if self.text.is_empty()
            || self.rect.right <= self.rect.left
            || self.rect.bottom <= self.rect.top
        {
            return;
        }
        let mut rect = self.rect;
        unsafe {
            let font = if self.font.0.is_null() {
                GetStockObject(DEFAULT_GUI_FONT)
            } else {
                self.font.0
            };
            let previous = SelectObject(dc, font);
            SetTextColor(dc, color);
            DrawTextW(
                dc,
                self.text.as_ptr(),
                self.text_len(),
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            if !previous.is_null() {
                SelectObject(dc, previous);
            }
        }
    }
}

pub(super) struct Card {
    width: i32,
    height: i32,
    dpi: u32,
    palette: Palette,
    title: Line,
    headline: Line,
    detail: Line,
    surface: Option<Buffer>,
    static_dirty: bool,
}

impl Card {
    pub(super) fn new(notice: PopupNotice, width: i32, height: i32, dpi: u32) -> Self {
        let x = px(18, dpi);
        let row = |top, bottom| RECT {
            left: x,
            right: width - x,
            top: px(top, dpi),
            bottom: px(bottom, dpi).min(height),
        };
        Self {
            width,
            height,
            dpi,
            palette: Palette::from_system(notice.accent),
            title: Line::new(notice.title, row(12, 36), px(14, dpi), true),
            headline: Line::new(notice.headline, row(42, 63), px(12, dpi), false),
            detail: Line::new(notice.detail, row(68, 90), px(11, dpi), false),
            surface: None,
            static_dirty: true,
        }
    }

    #[cfg(test)]
    pub(super) fn sample_text_fits(&self, dc: HDC) -> bool {
        [&self.title, &self.headline, &self.detail]
            .into_iter()
            .all(|line| {
                if line.text.is_empty() {
                    return true;
                }
                unsafe {
                    if line.font.0.is_null() {
                        return false;
                    }
                    let previous = SelectObject(dc, line.font.0);
                    let mut bounds = RECT::default();
                    let height = DrawTextW(
                        dc,
                        line.text.as_ptr(),
                        line.text_len(),
                        &mut bounds,
                        DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX,
                    );
                    SelectObject(dc, previous);
                    height > 0
                        && height <= line.rect.bottom - line.rect.top
                        && bounds.right <= line.rect.right - line.rect.left
                }
            })
    }

    #[cfg(test)]
    pub(super) fn paint_into_dc(&self, dc: HDC, remaining: f64) {
        let progress = self.progress_rect();
        let bar = progress_bar(progress.right - progress.left, remaining);
        self.draw_static(dc);
        self.draw_progress(dc, bar);
    }

    pub(super) fn update(&mut self, notice: PopupNotice) {
        let surface = self.surface.take();
        *self = Self::new(notice, self.width, self.height, self.dpi);
        self.surface = surface;
    }

    pub(super) fn progress_rect(&self) -> RECT {
        let margin = px(18, self.dpi).min((self.width - 1) / 2);
        let bottom = (self.height - px(11, self.dpi)).max(1);
        RECT {
            left: margin,
            top: (bottom - px(3, self.dpi)).max(0),
            right: self.width - margin,
            bottom,
        }
    }

    fn accent_strip_rect(&self) -> RECT {
        let strip_top = px(14, self.dpi).min((self.height - 1) / 2);
        RECT {
            left: 0,
            top: strip_top,
            right: px(4, self.dpi).min(self.width),
            bottom: self.height - strip_top,
        }
    }

    fn corner_radius(&self) -> f64 {
        f64::from(px(12, self.dpi).min(self.width / 2).min(self.height / 2))
    }

    fn draw_static(&self, dc: HDC) {
        let bounds = RECT {
            left: 0,
            top: 0,
            right: self.width,
            bottom: self.height,
        };
        unsafe {
            let brush = GetStockObject(DC_BRUSH);
            let old_brush = SelectObject(dc, brush);
            let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
            let old_mode = SetBkMode(dc, TRANSPARENT as i32);
            let old_color = SetTextColor(dc, self.palette.primary);
            let old_brush_color = SetDCBrushColor(dc, self.palette.background);
            FillRect(dc, &bounds, brush);

            let strip = self.accent_strip_rect();
            SetDCBrushColor(dc, self.palette.accent);
            FillRect(dc, &strip, brush);
            self.title.draw(dc, self.palette.primary);
            self.headline.draw(dc, self.palette.primary);
            self.detail.draw(dc, self.palette.secondary);

            SetDCBrushColor(dc, old_brush_color);
            SetTextColor(dc, old_color);
            SetBkMode(dc, old_mode);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
        }
    }

    fn apply_rounded_alpha(&self, pixels: &mut [u32]) {
        let width = self.width;
        let height = self.height;
        let radius = self.corner_radius();
        let strip = self.accent_strip_rect();
        let corner_pad = radius.ceil() as i32 + 2;
        let border_bgra = self.palette.border_bgra;
        let border_alpha = self.palette.border_alpha;
        for y in 0..height {
            let row = &mut pixels[(y * width) as usize..((y + 1) * width) as usize];
            let near_vertical_edge = y < corner_pad || y >= height - corner_pad;
            for (x_idx, pixel) in row.iter_mut().enumerate() {
                let x = x_idx as i32;
                if !near_vertical_edge && x >= 2 && x < width - 2 {
                    *pixel |= 0xFF00_0000;
                    continue;
                }
                let sdf = rounded_rect_sdf(x, y, width, height, radius);
                let alpha = ((0.5 - sdf).clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha == 0 {
                    *pixel = 0;
                    continue;
                }
                let mut color = *pixel & 0x00FF_FFFF;
                let in_strip =
                    x >= strip.left && x < strip.right && y >= strip.top && y < strip.bottom;
                if !in_strip && sdf > -1.5 {
                    let edge_t = (sdf + 1.5).clamp(0.0, 1.0);
                    let mix_a = (edge_t * f64::from(border_alpha)).round() as u8;
                    if mix_a > 0 {
                        color = blend_bgra(color, border_bgra, mix_a);
                    }
                }
                *pixel = premultiply_bgra(color, alpha);
            }
        }
    }

    fn opaque_rect(pixels: &mut [u32], width: i32, height: i32, rect: RECT) {
        let left = rect.left.clamp(0, width);
        let right = rect.right.clamp(left, width);
        let top = rect.top.clamp(0, height);
        let bottom = rect.bottom.clamp(top, height);
        for y in top..bottom {
            let row_start = (y * width) as usize;
            for pixel in &mut pixels[row_start + left as usize..row_start + right as usize] {
                *pixel |= 0xFF00_0000;
            }
        }
    }

    fn draw_progress(&self, dc: HDC, bar: ProgressBar) {
        let track = self.progress_rect();
        if track.right <= track.left || track.bottom <= track.top {
            return;
        }
        unsafe {
            let brush = GetStockObject(DC_BRUSH);
            let old_brush = SelectObject(dc, brush);
            let old_brush_color = SetDCBrushColor(dc, self.palette.track);
            FillRect(dc, &track, brush);

            if bar.filled_px > 0 {
                let filled = RECT {
                    right: (track.left + bar.filled_px).min(track.right),
                    ..track
                };
                SetDCBrushColor(dc, self.palette.accent);
                FillRect(dc, &filled, brush);
            }
            if bar.edge_alpha > 0 && track.left + bar.filled_px < track.right {
                let edge_left = track.left + bar.filled_px;
                let edge = RECT {
                    left: edge_left,
                    right: edge_left + 1,
                    ..track
                };
                SetDCBrushColor(
                    dc,
                    blend_color(self.palette.track, self.palette.accent, bar.edge_alpha),
                );
                FillRect(dc, &edge, brush);
            }

            SetDCBrushColor(dc, old_brush_color);
            SelectObject(dc, old_brush);
        }
    }
}

pub(crate) struct Buffer {
    pub(crate) dc: HDC,
    previous: HGDIOBJ,
    _bitmap: Object,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl Buffer {
    pub(crate) fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return None;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            let bitmap = Object(CreateDIBSection(
                screen,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                null_mut(),
                0,
            ));
            let dc = if bitmap.0.is_null() || bits.is_null() {
                null_mut()
            } else {
                CreateCompatibleDC(screen)
            };
            ReleaseDC(null_mut(), screen);
            if dc.is_null() {
                return None;
            }
            let previous = SelectObject(dc, bitmap.0);
            if previous.is_null() {
                DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                previous,
                _bitmap: bitmap,
                bits: bits.cast(),
                width,
                height,
            })
        }
    }

    pub(crate) fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize) }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            DeleteDC(self.dc);
        }
        // The bitmap then drops, after it is no longer selected into a DC.
    }
}

pub(super) fn present(hwnd: HWND, active: &mut Active, reposition: bool) -> io::Result<()> {
    let remaining = active.remaining();
    let progress = active.card.progress_rect();
    let bar = progress_bar(progress.right - progress.left, remaining);
    active.last_bar = Some(bar);

    let card = &mut active.card;
    if card.surface.is_none() {
        card.surface = Buffer::new(card.width, card.height);
        card.static_dirty = true;
    }
    let Some(mut surface) = card.surface.take() else {
        return Err(io::Error::last_os_error());
    };
    if card.static_dirty {
        card.draw_static(surface.dc);
        unsafe { GdiFlush() };
        card.apply_rounded_alpha(surface.pixels_mut());
        card.static_dirty = false;
    }
    card.draw_progress(surface.dc, bar);
    unsafe { GdiFlush() };
    Card::opaque_rect(surface.pixels_mut(), card.width, card.height, progress);

    let pos = active.origin;
    let size = SIZE {
        cx: card.width,
        cy: card.height,
    };
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let ok = unsafe {
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            if reposition { &pos } else { null() },
            &size,
            surface.dc,
            &src,
            0,
            &blend,
            ULW_ALPHA,
        )
    };
    card.surface = Some(surface);
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
