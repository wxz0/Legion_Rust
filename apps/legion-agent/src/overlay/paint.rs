use std::{io, ptr::null_mut};

use legion_common::overlay::{OverlayConfig, OverlayFontSize, OverlayLayout};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow},
    },
    w,
};

use super::layout::{Group, origin, scaled, stable_width};
use crate::popup::{Buffer, rounded_rect_sdf};

const BACKGROUND: u32 = 0x10_14_1c;
const LABEL: u32 = 0xa4_ae_c0;
const VALUE: u32 = 0xf5_f8_fc;
const SEPARATOR: u32 = 0x7a_86_98;
const TEXT_FLAGS: u32 = DT_NOPREFIX | DT_SINGLELINE;

#[derive(Default)]
pub(super) struct Renderer {
    buffers: Option<Surfaces>,
    fonts: Option<Fonts>,
    width: i32,
    layout: Option<OverlayLayout>,
}

struct Surfaces {
    output: Buffer,
    mask: Buffer,
    size: SIZE,
    mask_height: i32,
}

#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub work: RECT,
    pub dpi: u32,
}

impl Renderer {
    pub fn draw(
        &mut self,
        hwnd: HWND,
        config: &OverlayConfig,
        groups: &[Group],
        placement: Placement,
        unlocked: bool,
    ) -> io::Result<()> {
        let Placement { work, dpi } = placement;
        let style = (dpi, config.font_size);
        if self.fonts.as_ref().is_none_or(|fonts| fonts.style != style) {
            self.fonts = Some(Fonts::new(style)?);
            self.width = 0;
        }
        if self.layout != Some(config.layout) {
            self.width = 0;
            self.layout = Some(config.layout);
        }
        let fonts = self.fonts.as_ref().expect("fonts initialized");
        let runs = TextLayout::measure(fonts, groups, config.layout, dpi)?;
        let width = stable_width(runs.width, self.width, dpi, (work.right - work.left).max(1));
        let size = SIZE {
            cx: width,
            cy: runs.height.min((work.bottom - work.top).max(1)),
        };
        self.width = width;

        let mask_height = runs.row_height.min(size.cy);
        if self.buffers.as_ref().is_none_or(|old| {
            (old.size.cx, old.size.cy, old.mask_height) != (size.cx, size.cy, mask_height)
        }) {
            self.buffers = Some(Surfaces {
                output: Buffer::new(size.cx, size.cy).ok_or_else(io::Error::last_os_error)?,
                mask: Buffer::new(size.cx, mask_height).ok_or_else(io::Error::last_os_error)?,
                size,
                mask_height,
            });
        }
        let buffers = self.buffers.as_mut().expect("surfaces allocated");
        background(
            buffers.output.pixels_mut(),
            size,
            config.opacity_percent,
            dpi,
            unlocked,
        );
        runs.paint(&mut buffers.mask, &mut buffers.output, fonts, size);

        let position = origin(config, work, size, dpi);
        let source = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        if unsafe {
            UpdateLayeredWindow(
                hwnd,
                null_mut(),
                &position,
                &size,
                buffers.output.dc,
                &source,
                0,
                &blend,
                ULW_ALPHA,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

struct Font(HFONT);

impl Font {
    fn new(dpi: u32, size: OverlayFontSize, weight: u32) -> io::Result<Self> {
        let pixels = match size {
            OverlayFontSize::Small => 12,
            OverlayFontSize::Medium => 14,
            OverlayFontSize::Large => 17,
        };
        let font = unsafe {
            CreateFontW(
                -scaled(pixels, dpi),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                DEFAULT_PITCH as u32,
                w!("Segoe UI"),
            )
        };
        if font.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(font))
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}

struct Fonts {
    style: (u32, OverlayFontSize),
    label: Font,
    value: Font,
}

impl Fonts {
    fn new(style: (u32, OverlayFontSize)) -> io::Result<Self> {
        Ok(Self {
            style,
            label: Font::new(style.0, style.1, FW_NORMAL)?,
            value: Font::new(style.0, style.1, FW_SEMIBOLD)?,
        })
    }

    fn select(&self, dc: HDC, color: u32) -> HGDIOBJ {
        let font = if color == VALUE {
            &self.value
        } else {
            &self.label
        };
        unsafe { SelectObject(dc, font.0) }
    }
}

struct Run {
    text: Vec<u16>,
    color: u32,
    rect: RECT,
    align_right: bool,
}

impl Run {
    fn measure(dc: HDC, fonts: &Fonts, text: &str, color: u32) -> Self {
        let text: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT::default();
        let previous = fonts.select(dc, color);
        unsafe {
            DrawTextW(
                dc,
                text.as_ptr(),
                text.len() as i32,
                &mut rect,
                TEXT_FLAGS | DT_CALCRECT,
            );
            SelectObject(dc, previous);
        }
        Self {
            text,
            color,
            rect,
            align_right: false,
        }
    }

    fn place(&mut self, x: i32, y: i32) {
        self.rect.left += x;
        self.rect.right += x;
        self.rect.top += y;
        self.rect.bottom += y;
    }
}

struct TextLayout {
    runs: Vec<Run>,
    width: i32,
    height: i32,
    padding: i32,
    row_height: i32,
}

impl TextLayout {
    fn measure(
        fonts: &Fonts,
        groups: &[Group],
        layout: OverlayLayout,
        dpi: u32,
    ) -> io::Result<Self> {
        let dc = unsafe { GetDC(null_mut()) };
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let padding = scaled(13, dpi);
        let gap_y = scaled(3, dpi);
        let group_gap = scaled(17, dpi);
        let mut width = padding;
        let mut y = scaled(7, dpi);
        let mut row_height = 1;
        let mut runs = Vec::new();
        for group in groups {
            let mut x = if layout == OverlayLayout::Vertical {
                padding
            } else {
                width
            };
            let mut add = |text: &str, color, align_right| {
                let mut run = Run::measure(dc, fonts, text, color);
                row_height = row_height.max(run.rect.bottom);
                run.place(x, y);
                run.align_right = align_right;
                x = run.rect.right;
                runs.push(run);
            };
            add(group.label, LABEL, false);
            if layout == OverlayLayout::Vertical {
                let value = group.values.join(" / ");
                add(&format!("   {value}"), VALUE, true);
                width = width.max(x);
                y += row_height + gap_y;
            } else {
                add("  ", LABEL, false);
                for (index, value) in group.values.iter().enumerate() {
                    if index != 0 {
                        add(" / ", SEPARATOR, false);
                    }
                    add(value, VALUE, false);
                }
                width = x + group_gap;
            }
        }
        unsafe { ReleaseDC(null_mut(), dc) };
        if layout == OverlayLayout::Vertical {
            y -= gap_y;
        } else {
            width -= group_gap;
            y += row_height;
        }
        Ok(Self {
            runs,
            width: width + padding,
            height: y + scaled(7, dpi),
            padding,
            row_height,
        })
    }

    fn align_right(&mut self, width: i32) {
        for run in &mut self.runs {
            if run.align_right {
                run.place((width - self.padding - run.rect.right).max(0), 0);
            }
        }
    }

    fn paint(mut self, scratch: &mut Buffer, surface: &mut Buffer, fonts: &Fonts, size: SIZE) {
        self.align_right(size.cx);
        unsafe {
            SetBkMode(scratch.dc, TRANSPARENT as i32);
            SetTextColor(scratch.dc, 0x00ff_ffff);
        }
        // Runs on a line share a mask so clipping and any glyph overlap match the full surface.
        for row in self
            .runs
            .chunk_by(|left, right| left.rect.top == right.rect.top)
        {
            let top = row[0].rect.top;
            if top >= size.cy {
                break;
            }
            paint_mask(row, top, scratch, surface, fonts, size);
        }
    }
}

fn paint_mask(
    runs: &[Run],
    top: i32,
    scratch: &mut Buffer,
    surface: &mut Buffer,
    fonts: &Fonts,
    size: SIZE,
) {
    scratch.pixels_mut().fill(0);
    for run in runs {
        let mut rect = run.rect;
        rect.top -= top;
        rect.bottom -= top;
        let previous = fonts.select(scratch.dc, run.color);
        unsafe {
            DrawTextW(
                scratch.dc,
                run.text.as_ptr(),
                run.text.len() as i32,
                &mut rect,
                TEXT_FLAGS,
            );
            SelectObject(scratch.dc, previous);
        }
    }
    unsafe { GdiFlush() };
    let mask = scratch.pixels_mut();
    let pixels = surface.pixels_mut();
    for run in runs {
        for y in run.rect.top.max(0)..run.rect.bottom.min(size.cy) {
            let mask_row = (y - top) * size.cx;
            let output_row = y * size.cx;
            for x in run.rect.left.max(0)..run.rect.right.min(size.cx) {
                let coverage = ((mask[(mask_row + x) as usize] >> 8) & 255) as u8;
                if coverage != 0 {
                    let pixel = &mut pixels[(output_row + x) as usize];
                    *pixel = source_over(*pixel, run.color, coverage);
                }
            }
        }
    }
}

fn background(pixels: &mut [u32], size: SIZE, opacity: u8, dpi: u32, unlocked: bool) {
    let base = (u16::from(opacity) * 255 / 100) as u8;
    let radius = scaled(11, dpi) as f64;
    let (line_width, line_color, line_alpha) = if unlocked {
        (scaled(2, dpi), 0x4a_cc_f5, 232)
    } else {
        (scaled(1, dpi), 0xff_ff_ff, 28)
    };
    for (y, row) in pixels.chunks_exact_mut(size.cx as usize).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let distance = rounded_rect_sdf(x as i32, y as i32, size.cx, size.cy, radius);
            let outer = (0.5 - distance).clamp(0.0, 1.0);
            let inner = (0.5 - distance - f64::from(line_width)).clamp(0.0, 1.0);
            *pixel = source_over(0, BACKGROUND, (outer * f64::from(base)).round() as u8);
            *pixel = source_over(
                *pixel,
                line_color,
                ((outer - inner) * f64::from(line_alpha)).round() as u8,
            );
        }
    }
}

pub(super) fn source_over(destination: u32, color: u32, alpha: u8) -> u32 {
    let alpha = u32::from(alpha);
    let remaining = 255 - alpha;
    let channel = |shift: u32| {
        let foreground = (color >> shift) & 255;
        let background = (destination >> shift) & 255;
        (foreground * alpha + background * remaining + 127) / 255
    };
    let out_a = alpha + ((destination >> 24) * remaining + 127) / 255;
    (out_a << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_mask_matches_full_surface_pixels_at_each_layout_and_dpi() {
        let groups = [
            Group {
                label: "FPS",
                values: vec!["144".into()],
            },
            Group {
                label: "GPU",
                values: vec!["98%".into(), "67°C".into(), "112W".into()],
            },
            Group {
                label: "CPU",
                values: vec!["5.02GHz".into(), "--".into()],
            },
        ];
        for dpi in [96, 144, 192] {
            let fonts = Fonts::new((dpi, OverlayFontSize::Medium)).unwrap();
            for mode in [OverlayLayout::Horizontal, OverlayLayout::Vertical] {
                for clipped in [false, true] {
                    let mut reference = TextLayout::measure(&fonts, &groups, mode, dpi).unwrap();
                    let size = if clipped {
                        SIZE {
                            cx: reference.width / 2,
                            cy: reference.height - reference.row_height / 2,
                        }
                    } else {
                        SIZE {
                            cx: reference.width + scaled(12, dpi),
                            cy: reference.height,
                        }
                    };
                    let mut expected = Buffer::new(size.cx, size.cy).unwrap();
                    let mut actual = Buffer::new(size.cx, size.cy).unwrap();
                    background(expected.pixels_mut(), size, 75, dpi, clipped);
                    background(actual.pixels_mut(), size, 75, dpi, clipped);

                    let mut full_mask = Buffer::new(size.cx, size.cy).unwrap();
                    unsafe {
                        SetBkMode(full_mask.dc, TRANSPARENT as i32);
                        SetTextColor(full_mask.dc, 0x00ff_ffff);
                    }
                    reference.align_right(size.cx);
                    paint_mask(
                        &reference.runs,
                        0,
                        &mut full_mask,
                        &mut expected,
                        &fonts,
                        size,
                    );

                    let rows = TextLayout::measure(&fonts, &groups, mode, dpi).unwrap();
                    let mut row_mask = Buffer::new(size.cx, rows.row_height.min(size.cy)).unwrap();
                    assert!(row_mask.pixels_mut().len() < full_mask.pixels_mut().len());
                    rows.paint(&mut row_mask, &mut actual, &fonts, size);
                    assert!(
                        actual.pixels_mut() == expected.pixels_mut(),
                        "pixel mismatch for {mode:?} at {dpi} DPI with clipping {clipped}"
                    );
                }
            }
        }
    }
}
