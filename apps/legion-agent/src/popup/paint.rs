use super::{Active, PopupAccent, PopupNotice, px};
use std::{cell::RefCell, io, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::{COLORREF, ERROR_SUCCESS, HWND, RECT},
        Graphics::Gdi::*,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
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

pub(super) fn set_shape(hwnd: HWND, width: i32, height: i32, dpi: u32) -> io::Result<()> {
    let diameter = px(24, dpi).min(width).min(height);
    let region = Object(unsafe { CreateRoundRectRgn(0, 0, width, height, diameter, diameter) });
    if region.0.is_null() || unsafe { SetWindowRgn(hwnd, region.0, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // User32 owns the region after a successful SetWindowRgn (including replacement/close).
    std::mem::forget(region);
    Ok(())
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

struct Palette {
    background: COLORREF,
    primary: COLORREF,
    secondary: COLORREF,
    track: COLORREF,
    accent: COLORREF,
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
        // Cap the display input and avoid splitting UTF-16 surrogate pairs.
        let text = text
            .chars()
            .take(512)
            .collect::<String>()
            .encode_utf16()
            .collect();
        Self { text, font, rect }
    }

    fn draw(&self, dc: HDC, color: COLORREF) {
        if self.rect.right <= self.rect.left || self.rect.bottom <= self.rect.top {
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
                self.text.len() as i32,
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
        }
    }

    #[cfg(test)]
    pub(super) fn sample_text_fits(&self, dc: HDC) -> bool {
        [&self.title, &self.headline, &self.detail]
            .into_iter()
            .all(|line| unsafe {
                if line.font.0.is_null() {
                    return false;
                }
                let previous = SelectObject(dc, line.font.0);
                let mut bounds = RECT::default();
                let height = DrawTextW(
                    dc,
                    line.text.as_ptr(),
                    line.text.len() as i32,
                    &mut bounds,
                    DT_SINGLELINE | DT_CALCRECT | DT_NOPREFIX,
                );
                SelectObject(dc, previous);
                height > 0
                    && height <= line.rect.bottom - line.rect.top
                    && bounds.right <= line.rect.right - line.rect.left
            })
    }

    pub(super) fn update(&mut self, notice: PopupNotice) {
        *self = Self::new(notice, self.width, self.height, self.dpi);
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

    fn draw(&self, dc: HDC, remaining: f64) {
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
            let diameter = px(24, self.dpi);
            RoundRect(dc, 0, 0, self.width, self.height, diameter, diameter);

            let strip_top = px(13, self.dpi).min((self.height - 1) / 2);
            let strip = RECT {
                left: 0,
                top: strip_top,
                right: px(4, self.dpi).min(self.width),
                bottom: self.height - strip_top,
            };
            SetDCBrushColor(dc, self.palette.accent);
            FillRect(dc, &strip, brush);
            self.title.draw(dc, self.palette.primary);
            self.headline.draw(dc, self.palette.primary);
            self.detail.draw(dc, self.palette.secondary);

            let mut progress = self.progress_rect();
            SetDCBrushColor(dc, self.palette.track);
            FillRect(dc, &progress, brush);
            progress.right = progress.left
                + (f64::from(progress.right - progress.left) * remaining).round() as i32;
            SetDCBrushColor(dc, self.palette.accent);
            FillRect(dc, &progress, brush);
            SetDCBrushColor(dc, old_brush_color);
            SetTextColor(dc, old_color);
            SetBkMode(dc, old_mode);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
        }
    }
}

struct Buffer {
    dc: HDC,
    previous: HGDIOBJ,
    _bitmap: Object,
}

impl Buffer {
    fn new(target: HDC, width: i32, height: i32) -> Option<Self> {
        unsafe {
            let bitmap = Object(CreateCompatibleBitmap(target, width, height));
            if bitmap.0.is_null() {
                return None;
            }
            let dc = CreateCompatibleDC(target);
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
            })
        }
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

pub(super) fn paint(hwnd: HWND, active: &RefCell<Option<Active>>) {
    unsafe {
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut paint);
        if !dc.is_null() {
            if let Some(active) = active.borrow().as_ref() {
                let remaining = 1.0
                    - (active.started.elapsed().as_secs_f64() / active.duration.as_secs_f64())
                        .min(1.0);
                let card = &active.card;
                if let Some(buffer) = Buffer::new(dc, card.width, card.height) {
                    card.draw(buffer.dc, remaining);
                    let rect = paint.rcPaint;
                    BitBlt(
                        dc,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        buffer.dc,
                        rect.left,
                        rect.top,
                        SRCCOPY,
                    );
                } else {
                    card.draw(dc, remaining);
                }
            }
            EndPaint(hwnd, &paint);
        }
    }
}
