use legion_common::{
    Telemetry,
    overlay::{OverlayAnchor, OverlayConfig},
};
use legion_hal::backends::fps_etw::FpsReading;
use windows_sys::Win32::Foundation::{POINT, RECT, SIZE};

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Group {
    pub label: &'static str,
    pub values: Vec<String>,
}

pub(super) fn groups(
    config: &OverlayConfig,
    sample: Telemetry,
    fps: FpsReading,
    clock: Option<(u16, u16)>,
) -> Vec<Group> {
    let metrics = config.metrics;
    let mut groups = Vec::with_capacity(6);
    let mut add = |label, values: &[(bool, Option<String>)]| {
        let values: Vec<_> = values
            .iter()
            .filter(|(enabled, _)| *enabled)
            .map(|(_, value)| value.clone().unwrap_or_else(|| "--".to_owned()))
            .collect();
        if !values.is_empty() {
            groups.push(Group { label, values });
        }
    };
    add(
        "TIME",
        &[(metrics.clock, clock.map(|(h, m)| format!("{h:02}:{m:02}")))],
    );
    add("FPS", &[(metrics.fps, unit(fps.fps, ""))]);
    add(
        "1% Low",
        &[(metrics.one_percent_low, unit(fps.one_percent_low, ""))],
    );
    add(
        "GPU",
        &[
            (metrics.gpu_percent, unit(sample.gpu_percent, "%")),
            (metrics.gpu_mhz, frequency(sample.gpu_mhz)),
            (
                metrics.gpu_power,
                unit(
                    sample.gpu_power_mw.map(|mw| mw.saturating_add(500) / 1000),
                    "W",
                ),
            ),
            (metrics.gpu_celsius, unit(sample.gpu_celsius, "°C")),
            (metrics.gpu_fan_rpm, unit(sample.fan2_rpm, "RPM")),
            (
                metrics.gpu_vram_percent,
                sample
                    .gpu_vram_percent
                    .map(|percent| format!("{percent}% VRAM")),
            ),
        ],
    );
    add(
        "CPU",
        &[
            (metrics.cpu_percent, unit(sample.cpu_percent, "%")),
            (metrics.cpu_mhz, frequency(sample.cpu_mhz)),
            (metrics.cpu_celsius, unit(sample.cpu_celsius, "°C")),
            (metrics.cpu_fan_rpm, unit(sample.fan1_rpm, "RPM")),
        ],
    );
    add(
        "DRAM",
        &[
            (metrics.memory_percent, unit(sample.memory_percent, "%")),
            (metrics.memory_mhz, unit(sample.memory_mhz, "MT/s")),
        ],
    );
    groups
}

fn unit(value: Option<impl std::fmt::Display>, suffix: &str) -> Option<String> {
    value.map(|value| format!("{value}{suffix}"))
}

fn frequency(mhz: Option<u32>) -> Option<String> {
    mhz.map(|mhz| {
        if mhz >= 1000 {
            format!("{:.2}GHz", f64::from(mhz) / 1000.0)
        } else {
            format!("{mhz}MHz")
        }
    })
}

pub(super) fn scaled(px: i32, dpi: u32) -> i32 {
    (px * dpi.clamp(96, 768) as i32 + 48) / 96
}

pub(super) fn origin(config: &OverlayConfig, work: RECT, size: SIZE, dpi: u32) -> POINT {
    let margin = scaled(12, dpi);
    let left = work.left + margin;
    let top = work.top + margin;
    let right = work.right - margin - size.cx;
    let bottom = work.bottom - margin - size.cy;
    let point = match config.anchor {
        OverlayAnchor::TopLeft => POINT { x: left, y: top },
        OverlayAnchor::TopRight => POINT { x: right, y: top },
        OverlayAnchor::BottomLeft => POINT { x: left, y: bottom },
        OverlayAnchor::BottomRight => POINT {
            x: right,
            y: bottom,
        },
        OverlayAnchor::Custom => POINT {
            x: config.custom_x,
            y: config.custom_y,
        },
    };
    clamp(point, work, size)
}

pub(super) fn clamp(point: POINT, work: RECT, size: SIZE) -> POINT {
    POINT {
        x: point
            .x
            .clamp(work.left, (work.right - size.cx).max(work.left)),
        y: point
            .y
            .clamp(work.top, (work.bottom - size.cy).max(work.top)),
    }
}

pub(super) fn stable_width(measured: i32, previous: i32, dpi: u32, maximum: i32) -> i32 {
    previous.clamp(
        measured.min(maximum),
        (measured + scaled(32, dpi)).min(maximum),
    )
}
