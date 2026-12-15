use std::{
    collections::VecDeque,
    fmt::Write,
    rc::Rc,
    time::{Duration, Instant},
};

use legion_common::{
    DriverStatus, GraphicsMode, KeyboardKind, PerformanceMode, PowerLimit, Snapshot, Telemetry,
};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};

use crate::{
    AppWindow, Choice, Curve, Device, Info, Metric, Page, Plot, PluginRow, PowerControl, Sample,
};

const HISTORY_LENGTH: usize = 60;

#[derive(Default)]
pub struct ViewState {
    pub latest: Option<Snapshot>,
    pub editor: crate::editor::Editor,
    history: VecDeque<Reading>,
    next_sample: Option<Instant>,
}

struct Reading {
    at: Instant,
    date: String,
    time: String,
    sample: Telemetry,
}

impl ViewState {
    pub fn update(&mut self, window: &AppWindow, snapshot: Snapshot) {
        let previous = self.latest.as_ref();
        let device = window.global::<Device>();
        device.set_connected(true);
        device.set_mock(snapshot.mock);
        device.set_nvidia_sensors_visible(snapshot.mock || snapshot.advanced.graphics.is_some());
        device.set_writable(snapshot.conflicts.as_ref().is_some_and(Vec::is_empty));
        if previous.is_none_or(|old| old.conflicts != snapshot.conflicts) {
            let warning = match &snapshot.conflicts {
                Some(names) if names.is_empty() => String::new(),
                Some(names) => format!(
                    "联想控制服务正在运行，硬件写入已暂停（{}）",
                    names.join("、")
                ),
                None => "无法检查联想控制服务状态，硬件写入已暂停。".into(),
            };
            device.set_warning(warning.into());
        }
        if previous.is_none_or(|old| old.machine != snapshot.machine) {
            let machine = snapshot.machine.as_ref();
            device.set_model(
                machine
                    .and_then(|m| m.model.as_deref())
                    .unwrap_or(if snapshot.mock {
                        "Legion 模拟设备"
                    } else {
                        "Legion Rust"
                    })
                    .into(),
            );
            let identity = machine.map_or_else(String::new, |m| {
                [
                    m.machine_type.clone(),
                    m.bios_version
                        .as_ref()
                        .map(|bios| format!("BIOS {}", bios.raw)),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("   ·   ")
            });
            device.set_identity(identity.into());
            device.set_drivers(model(machine.into_iter().flat_map(|m| {
                [
                    Info {
                        label: "联想 WMI".into(),
                        value: driver_label(m.drivers.lenovo_wmi).into(),
                    },
                    Info {
                        label: "EnergyDrv".into(),
                        value: driver_label(m.drivers.energy_drv).into(),
                    },
                ]
            })));
            device.set_quirks(model(
                machine
                    .into_iter()
                    .flat_map(|m| m.applied_quirks.iter().map(|v| v.as_str().into())),
            ));
        }

        let custom = snapshot.advanced.custom_power.as_ref();
        let adjustable = custom.filter(|power| !power.limits.is_empty());
        let active = snapshot
            .performance_mode
            .map(mode_index)
            .or_else(|| custom.filter(|power| power.active).map(|_| 3));
        device.set_mode(active.unwrap_or(-1));
        if previous.is_none_or(|old| {
            old.performance_modes != snapshot.performance_modes
                || old
                    .advanced
                    .custom_power
                    .as_ref()
                    .is_some_and(|power| !power.limits.is_empty())
                    != adjustable.is_some()
        }) {
            device.set_modes(model(
                snapshot
                    .performance_modes
                    .iter()
                    .copied()
                    .map(mode_index)
                    .chain(adjustable.map(|_| 3)),
            ));
        }
        device.set_custom_mode(custom.is_some());
        if previous.is_none_or(|old| old.advanced.custom_power != snapshot.advanced.custom_power) {
            device.set_limits(model(custom.into_iter().flat_map(|power| {
                power.limits.iter().map(|value| {
                    let (name, id) = match value.limit {
                        PowerLimit::CpuPl1 => ("CPU PL1", 0),
                        PowerLimit::CpuPl2 => ("CPU PL2", 1),
                        PowerLimit::GpuTgp => ("GPU TGP", 2),
                    };
                    PowerControl {
                        name: name.into(),
                        id,
                        watts: value.watts as i32,
                        low: value.min_watts as i32,
                        high: value.max_watts as i32,
                        step: value.step_watts as i32,
                    }
                })
            })));
            device.set_fans(model(custom.into_iter().flat_map(|power| {
                power.firmware_fans.iter().filter_map(|fan| {
                    let n = fan.temperatures.len().min(fan.speeds.len());
                    if n < 2 {
                        return None;
                    }
                    let low = i32::from(fan.min_speed);
                    let range = (i32::from(fan.max_speed) - low).max(1);
                    let points = (0..n)
                        .map(|index| {
                            format!("{}° / {}", fan.temperatures[index], fan.speeds[index])
                        })
                        .collect::<Vec<_>>()
                        .join("   ");
                    let mut plot = String::new();
                    for (index, speed) in fan.speeds[..n].iter().enumerate() {
                        let x = index * 100 / (n - 1);
                        let y = 100 - (i32::from(*speed) - low).clamp(0, range) * 100 / range;
                        let _ = write!(plot, "{}{x} {y} ", if index == 0 { 'M' } else { 'L' });
                    }
                    Some(Curve {
                        label: format!("风扇 {} · {} 个温度点", fan.fan, n).into(),
                        plot: plot.into(),
                        points: points.into(),
                    })
                })
            })));
        }

        device.set_graphics(match snapshot.advanced.graphics {
            Some(GraphicsMode::Hybrid) => 0,
            Some(GraphicsMode::Discrete) => 1,
            None => -1,
        });
        if previous.is_none_or(|old| old.advanced.display != snapshot.advanced.display) {
            let display = snapshot.advanced.display.as_ref();
            device.set_refresh(display.map_or(0, |display| display.refresh_hz as i32));
            device.set_rates(model(display.into_iter().flat_map(|display| {
                display.rates_hz.iter().map(|hz| Choice {
                    label: format!("{hz} Hz").into(),
                    value: *hz as i32,
                })
            })));
        }
        device.set_conservation_supported(snapshot.battery_conservation.is_some());
        device.set_conservation(snapshot.battery_conservation.unwrap_or(false));
        device.set_rapid_supported(snapshot.advanced.rapid_charge.is_some());
        device.set_rapid(snapshot.advanced.rapid_charge.unwrap_or(false));
        let preset_target = crate::presets::target(&snapshot);
        if previous.and_then(crate::presets::target) != preset_target {
            crate::presets::refresh(&device, preset_target.as_deref());
        }
        device.set_keyboard(match snapshot.advanced.keyboard {
            Some(KeyboardKind::FourZone) => 1,
            Some(KeyboardKind::Spectrum) => 2,
            None => 0,
        });
        device.set_brightness(snapshot.advanced.keyboard_brightness.map_or(-1, i32::from));
        if previous.is_none_or(|old| {
            old.advanced.keyboard_zones != snapshot.advanced.keyboard_zones
                || old.advanced.keyboard_color != snapshot.advanced.keyboard_color
        }) {
            let colors = snapshot
                .advanced
                .keyboard_zones
                .or_else(|| snapshot.advanced.keyboard_color.map(|color| [color; 4]));
            device.set_keyboard_zones(model((0..4).map(|index| {
                colors.map_or_else(SharedString::default, |colors| {
                    let color = colors[index];
                    format!("#{:02X}{:02X}{:02X}", color.red, color.green, color.blue).into()
                })
            })));
        }
        if previous.is_none_or(|old| {
            old.extensions != snapshot.extensions || old.active_plugins != snapshot.active_plugins
        }) {
            if let Some(extensions) = &snapshot.extensions {
                device.set_plugins_configured(extensions.plugins.is_some());
                device.set_plugins(model(extensions.plugins.iter().flatten().map(|plugin| {
                    PluginRow {
                        id: plugin.id.as_str().into(),
                        enabled: plugin.enabled,
                        can_enable: plugin.can_enable,
                        permissions: if !plugin.can_enable {
                            "清单未授权执行".into()
                        } else if plugin.permissions.is_empty() {
                            "未申请设备权限".into()
                        } else {
                            plugin.permissions.join("、").into()
                        },
                    }
                })));
                device.set_plugin_log(model(
                    extensions
                        .plugin_log
                        .iter()
                        .map(|entry| entry.as_str().into()),
                ));
            } else {
                device.set_plugins_configured(!snapshot.active_plugins.is_empty());
                device.set_plugins(model(snapshot.active_plugins.iter().map(|id| PluginRow {
                    id: id.as_str().into(),
                    enabled: true,
                    can_enable: false,
                    permissions: "已加载".into(),
                })));
                device.set_plugin_log(model([]));
            }
            self.editor.sync(window, &snapshot);
        } else if previous.is_none_or(|old| {
            old.advanced != snapshot.advanced
                || old.performance_modes != snapshot.performance_modes
                || old.battery_conservation != snapshot.battery_conservation
        }) {
            self.editor.sync(window, &snapshot);
        }
        match device.get_page() {
            Page::Performance if !device.get_custom_mode() => device.set_page(Page::Dashboard),
            Page::Gpu if device.get_graphics() < 0 && device.get_refresh() == 0 => {
                device.set_page(Page::Dashboard)
            }
            Page::Battery
                if !device.get_conservation_supported() && !device.get_rapid_supported() =>
            {
                device.set_page(Page::Dashboard)
            }
            Page::Keyboard if device.get_keyboard() == 0 => device.set_page(Page::Dashboard),
            _ => {}
        }
        self.latest = Some(snapshot);
    }

    pub fn sample(&mut self, window: &AppWindow, active: bool) {
        if !active {
            self.next_sample = None;
            return;
        }
        let Some(state) = self.latest.as_ref() else {
            return;
        };
        let device = window.global::<Device>();
        if !device.get_connected() {
            return;
        }
        let now = Instant::now();
        if self.next_sample.is_some_and(|next| now < next) {
            return;
        }
        self.next_sample = Some(
            self.next_sample
                .map_or(now + Duration::from_secs(1), |next| {
                    (next + Duration::from_secs(1)).max(now + Duration::from_millis(100))
                }),
        );
        let mut sample = state.telemetry;
        if !state.mock && !device.get_gpu_poll() {
            sample.gpu_celsius = None;
            sample.gpu_percent = None;
            sample.gpu_mhz = None;
        }
        let mut metrics = vec![metric(
            "CPU",
            reading(sample.cpu_celsius, "°C"),
            sample.cpu_percent,
            "温度 · Lenovo 传感器",
            [
                info("利用率", sample.cpu_percent, "%"),
                info("平均频率", sample.cpu_mhz, "MHz"),
            ],
        )];
        if state.mock
            || device.get_gpu_poll()
            || self
                .history
                .iter()
                .any(|row| row.sample.gpu_celsius.is_some())
        {
            metrics.push(metric(
                "GPU",
                reading(sample.gpu_celsius, "°C"),
                sample.gpu_percent,
                "核心温度 · NVIDIA",
                [
                    info("利用率", sample.gpu_percent, "%"),
                    info("核心频率", sample.gpu_mhz, "MHz"),
                ],
            ));
        }
        if sample.fan1_rpm.is_some()
            || sample.fan2_rpm.is_some()
            || self
                .history
                .iter()
                .any(|row| row.sample.fan1_rpm.is_some() || row.sample.fan2_rpm.is_some())
        {
            metrics.push(metric(
                "风扇",
                reading(sample.fan1_rpm, "RPM"),
                None,
                "风扇 1",
                [info("风扇 2", sample.fan2_rpm, "RPM")],
            ));
        }
        if sample.battery_percent.is_some() || state.battery_conservation.is_some() {
            metrics.push(metric(
                "电池电量",
                reading(sample.battery_percent, "%"),
                sample.battery_percent,
                "剩余电量",
                [],
            ));
        }
        device.set_metrics(model(metrics));
        if sample == Telemetry::default() {
            return;
        }
        let mut local = SYSTEMTIME::default();
        // GetLocalTime writes one SYSTEMTIME into an initialized writable buffer.
        unsafe { GetLocalTime(&mut local) };
        let date = format!("{:04}-{:02}-{:02}", local.wYear, local.wMonth, local.wDay);
        let time = format!(
            "{:02}:{:02}:{:02}",
            local.wHour, local.wMinute, local.wSecond
        );
        if self.history.len() == HISTORY_LENGTH {
            self.history.pop_front();
        }
        self.history.push_back(Reading {
            at: now,
            date,
            time,
            sample,
        });
        device.set_samples(model(self.history.iter().rev().take(12).map(|row| {
            Sample {
                timestamp: row.time.as_str().into(),
                cpu: format!(
                    "{} · {}\n{}",
                    reading(row.sample.cpu_celsius, "°C"),
                    reading(row.sample.cpu_percent, "%"),
                    reading(row.sample.cpu_mhz, "MHz")
                )
                .into(),
                gpu: format!(
                    "{} · {}\n{}",
                    reading(row.sample.gpu_celsius, "°C"),
                    reading(row.sample.gpu_percent, "%"),
                    reading(row.sample.gpu_mhz, "MHz")
                )
                .into(),
                fans: format!(
                    "{}\n{}",
                    reading(row.sample.fan1_rpm, "RPM"),
                    reading(row.sample.fan2_rpm, "RPM")
                )
                .into(),
                battery: reading(row.sample.battery_percent, "%"),
            }
        })));
        device.set_plot(Plot {
            cpu: self.plot(now, |value| value.cpu_percent.map(i32::from)),
            gpu: self.plot(now, |value| value.gpu_celsius),
            battery: self.plot(now, |value| value.battery_percent.map(i32::from)),
        });
    }

    pub fn csv(&self) -> String {
        let mut csv = "local_timestamp,cpu_percent,gpu_celsius,battery_percent,cpu_celsius,cpu_mhz,gpu_percent,gpu_mhz,fan1_rpm,fan2_rpm\r\n".to_owned();
        for row in &self.history {
            let value =
                |number: Option<i64>| number.map_or_else(String::new, |value| value.to_string());
            let _ = write!(
                csv,
                "{}T{},{},{},{},{},{},{},{},{},{}\r\n",
                row.date,
                row.time,
                value(row.sample.cpu_percent.map(i64::from)),
                value(row.sample.gpu_celsius.map(i64::from)),
                value(row.sample.battery_percent.map(i64::from)),
                value(row.sample.cpu_celsius.map(i64::from)),
                value(row.sample.cpu_mhz.map(i64::from)),
                value(row.sample.gpu_percent.map(i64::from)),
                value(row.sample.gpu_mhz.map(i64::from)),
                value(row.sample.fan1_rpm.map(i64::from)),
                value(row.sample.fan2_rpm.map(i64::from)),
            );
        }
        csv
    }

    fn plot(&self, now: Instant, value: impl Fn(Telemetry) -> Option<i32>) -> SharedString {
        let mut path = String::new();
        let mut previous = None;
        for row in &self.history {
            let elapsed = now.duration_since(row.at).as_millis();
            if elapsed > 59_000 {
                continue;
            }
            let Some(point) = value(row.sample) else {
                previous = None;
                continue;
            };
            let x = 589.0 - elapsed as f64 / 100.0;
            let y = 119 - point.clamp(0, 100) * 118 / 100;
            if previous.is_none_or(|old| row.at.duration_since(old) > Duration::from_millis(1750)) {
                let _ = write!(path, "M{} {y} L{x} {y} ", x - 1.5);
            } else {
                let _ = write!(path, "L{x} {y} ");
            }
            previous = Some(row.at);
        }
        path.into()
    }
}

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from_iter(items)))
}

fn metric(
    name: &str,
    value: SharedString,
    percent: Option<u8>,
    detail: &str,
    rows: impl IntoIterator<Item = Info>,
) -> Metric {
    Metric {
        name: name.into(),
        value,
        detail: detail.into(),
        fill: percent.map_or(-1.0, |value| f32::from(value.min(100)) / 100.0),
        rows: model(rows),
    }
}

fn info(label: &str, value: Option<impl std::fmt::Display>, unit: &str) -> Info {
    Info {
        label: label.into(),
        value: reading(value, unit),
    }
}

fn reading(value: Option<impl std::fmt::Display>, unit: &str) -> SharedString {
    value.map_or_else(|| "—".into(), |value| format!("{value} {unit}").into())
}

fn mode_index(mode: PerformanceMode) -> i32 {
    match mode {
        PerformanceMode::Quiet => 0,
        PerformanceMode::Balanced => 1,
        PerformanceMode::Performance => 2,
    }
}

fn driver_label(status: DriverStatus) -> &'static str {
    match status {
        DriverStatus::Ready => "就绪",
        DriverStatus::Unavailable => "未安装或不支持",
        DriverStatus::AccessDenied => "访问受限",
        DriverStatus::Failed => "检查失败",
    }
}
