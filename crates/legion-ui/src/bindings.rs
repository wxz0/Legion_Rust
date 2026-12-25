use std::rc::Rc;

use legion_common::game_scheduler::{GameSchedulerPhase, GameSchedulerStatus};
use legion_common::plugin_ui::{UiContribution, UiControl, UiSlot};
use legion_common::{
    AlwaysOnUsbMode, BatteryHealth, CpuOcFirmwareRow, DriverStatus, GraphicsMode, InstantBootMode,
    KeyboardKind, PerformanceMode, PowerLimit, PowerPlan, ProfileFan, Snapshot, Telemetry,
};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{
    AppWindow, Choice, CpuOcControl, Device, GameLive, Info, Metric, Page, PluginControlItem,
    PluginNavItem, PluginRow, PluginSectionItem, PowerControl,
};

#[derive(Default)]
pub struct ViewState {
    pub latest: Option<Snapshot>,
    pub editor: crate::editor::Editor,
    pub(crate) game_editor: crate::game_scheduler_editor::Editor,
    pub(crate) overlay_editor: crate::overlay_editor::Editor,
    /// Id of the power profile shown by the sliders; `None` follows the active profile.
    pub(crate) power_edit: Option<String>,
    /// Name of a profile just created, selected for editing once it appears.
    pub(crate) power_select_name: Option<String>,
    /// Unsaved fan and power plan of the edited profile, and the fan shown in the chart.
    pub(crate) profile_draft: ProfileDraft,
}

#[derive(Default)]
pub(crate) struct ProfileDraft {
    pub(crate) fan: Option<ProfileFan>,
    pub(crate) plan: Option<PowerPlan>,
    pub(crate) sensor: usize,
    pub(crate) hint: String,
}

impl ViewState {
    pub fn update(&mut self, window: &AppWindow, snapshot: Snapshot) {
        let previous = self.latest.as_ref();
        let device = window.global::<Device>();
        let was_connected = device.get_connected();
        device.set_power_profile_apply_failed(
            snapshot
                .extensions
                .as_ref()
                .is_some_and(|ext| ext.power_profile_apply_failed),
        );
        if !device.get_connected() || previous.is_none_or(|old| old.telemetry != snapshot.telemetry)
        {
            show_dashboard(&device, snapshot.telemetry);
        }
        let game_status = crate::game_scheduler_editor::status(&snapshot);
        if !device.get_connected()
            || previous.and_then(crate::game_scheduler_editor::status) != game_status
        {
            show_game_status(&device, game_status);
            self.game_editor.set_running(&device, game_status);
        }
        if previous.is_none_or(|old| old.advanced.custom_power != snapshot.advanced.custom_power) {
            self.game_editor
                .render(&device, snapshot.advanced.custom_power.as_ref());
        }
        self.game_editor.set_power_profiles(&device, &snapshot);
        device.set_connected(true);
        self.overlay_editor
            .observe(&device, crate::overlay_editor::status(&snapshot));
        device.set_mock(snapshot.mock);
        device.set_writable(
            device.get_agent_version_warning().is_empty()
                && snapshot.conflicts.as_ref().is_some_and(Vec::is_empty),
        );
        if previous.is_none_or(|old| old.conflicts != snapshot.conflicts) {
            let (warning, conflict_warning) = match &snapshot.conflicts {
                Some(names) if names.is_empty() => (String::new(), false),
                Some(_) => (
                    "检测到联想官方软件正在运行，暂无法修改硬件设置。".into(),
                    true,
                ),
                None => (
                    "无法检查联想官方软件状态，暂无法修改硬件设置。".into(),
                    true,
                ),
            };
            device.set_warning(warning.into());
            device.set_conflict_warning(conflict_warning);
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
                        label: "联想控制驱动 (WMI)".into(),
                        value: driver_label(m.drivers.lenovo_wmi).into(),
                    },
                    Info {
                        label: "电源驱动 (EnergyDrv)".into(),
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
        let tuning_warning = snapshot
            .advanced
            .custom_power_conflicts
            .as_ref()
            .filter(|names| !names.is_empty());
        device.set_custom_warning(
            tuning_warning
                .map(|_| "联想官方软件正在运行，请先前往「设置」关闭。")
                .unwrap_or_default()
                .into(),
        );
        let adjustable =
            custom.filter(|power| !power.limits.is_empty() || power.fan_full_speed.is_some());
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
                    .is_some_and(|power| !power.limits.is_empty() || power.fan_full_speed.is_some())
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
        let cpu_oc = snapshot.advanced.cpu_oc.as_ref();
        device.set_cpu_oc_supported(cpu_oc.is_some_and(|state| state.supported));
        device.set_cpu_oc_bios_enabled(cpu_oc.is_some_and(|state| state.bios_oc_enabled));
        let mode_allowed = cpu_oc.is_some_and(|state| state.mode_allowed)
            && active.is_none_or(|index| matches!(index, 2 | 3));
        device.set_cpu_oc_mode_allowed(mode_allowed);
        device.set_cpu_oc_enabled(cpu_oc.is_some_and(|state| state.enabled));
        let status = cpu_oc
            .map(|state| {
                let hardware = match state.hardware_supported {
                    Some(true) => "支持",
                    Some(false) => "不支持",
                    None => "待确认",
                };
                let firmware = match state.firmware_open {
                    Some(true) => "已开放",
                    Some(false) => "未开放",
                    None => "待确认",
                };
                let effective = match state.effective {
                    Some(true) => "已生效",
                    Some(false) => "未生效",
                    None => "待确认",
                };
                format!("硬件 {hardware}    当前模式固件 {firmware}    实际状态 {effective}")
            })
            .unwrap_or_default();
        device.set_cpu_oc_status(status.into());
        device.set_cpu_oc_reboot_required(cpu_oc.is_some_and(|state| state.reboot_required));
        let warning = match cpu_oc {
            Some(state) if state.warning.is_some() => state.warning.as_deref().unwrap_or_default(),
            Some(state) if !state.bios_oc_enabled => "BIOS 尚未开启 CPU 超频。",
            Some(state) if !state.ac_fit => "请连接符合超频要求的电源适配器。",
            Some(_) if !mode_allowed => "CPU 超频仅在性能或自定义模式下可用。",
            Some(_) if !snapshot.conflicts.as_ref().is_some_and(Vec::is_empty) => {
                "请先确认没有其他联想控制服务正在运行。"
            }
            _ => "",
        };
        device.set_cpu_oc_warning(warning.into());
        if previous.is_none_or(|old| old.advanced.cpu_oc != snapshot.advanced.cpu_oc) {
            let ranges = cpu_oc
                .filter(|state| state.supported && state.params.is_empty())
                .and_then(|state| state.firmware.as_ref())
                .into_iter()
                .flat_map(|fw| fw.rows.iter().filter(|row| row.active).map(cpu_oc_range))
                .collect();
            sync_model(&device.get_cpu_oc_ranges(), ranges, |next| {
                device.set_cpu_oc_ranges(next)
            });
            let rows = cpu_oc
                .into_iter()
                .flat_map(|state| {
                    state.params.iter().map(|param| CpuOcControl {
                        tune_id: i32::from_ne_bytes(param.tune_id.to_ne_bytes()),
                        name: param.name.as_str().into(),
                        unit: param.unit.as_str().into(),
                        value: param.value as i32,
                        low: param.min as i32,
                        high: param.max as i32,
                        step: param.step as i32,
                        default_value: param.default_value as i32,
                        oc_default: param.oc_default as i32,
                        negative_display: param.negative_display,
                        editable: state.mode_allowed && state.bios_oc_enabled && state.ac_fit,
                    })
                })
                .collect::<Vec<_>>();
            sync_model(&device.get_cpu_oc_items(), rows, |next| {
                device.set_cpu_oc_items(next)
            });
        }
        let gpu_oc = snapshot.advanced.gpu_oc.as_ref();
        device.set_gpu_oc_supported(gpu_oc.is_some_and(|state| state.supported));
        let tabs = [
            device.get_custom_mode(),
            device.get_cpu_oc_supported(),
            device.get_gpu_oc_supported(),
        ];
        if tabs.get(device.get_performance_tab() as usize) != Some(&true) {
            device.set_performance_tab(tabs.iter().position(|v| *v).unwrap_or(0) as i32);
        }
        device.set_gpu_oc_ready(
            gpu_oc.is_some_and(|state| state.ac_fit && !state.asleep)
                && snapshot.conflicts.as_ref().is_some_and(Vec::is_empty),
        );
        device.set_gpu_oc_mode_allowed(
            gpu_oc.is_some_and(|state| state.mode_allowed) && matches!(active, Some(1..=3)),
        );
        device.set_gpu_oc_enabled(gpu_oc.is_some_and(|gpu| gpu.switch_checked()));
        device
            .set_gpu_oc_confirmed(gpu_oc.is_some_and(|gpu| !gpu.asleep && gpu.effective.is_some()));
        let detail = gpu_oc.map_or("", |gpu| {
            if gpu.asleep {
                return "独显休眠或供电状态未知，暂时无法读取偏移。";
            }
            match (gpu.firmware_enabled(), gpu.effective) {
                (Some(true), Some(false)) => "联想当前模式已开启超频，驱动偏移为零。",
                (Some(false), Some(true)) => "联想当前模式已关闭超频，驱动仍有偏移。",
                (Some(true), None) => "联想当前模式已开启超频，尚未确认驱动偏移。",
                (Some(false), None) => "联想当前模式已关闭超频，尚未确认驱动偏移。",
                (None, None) => "暂时无法确认超频状态。",
                (None, Some(_)) => "联想当前模式的开关未知，已按驱动偏移显示。",
                _ => "",
            }
        });
        device.set_gpu_oc_detail(detail.into());
        device.set_gpu_oc_paused(gpu_oc.is_some_and(|state| state.paused));
        device.set_gpu_oc_asleep(gpu_oc.is_some_and(|state| state.asleep));
        device.set_gpu_oc_warning(
            gpu_oc
                .and_then(|state| state.warning.as_deref())
                .unwrap_or_default()
                .into(),
        );
        if let Some(state) = gpu_oc {
            device.set_gpu_core_offset(state.core_offset_mhz);
            device.set_gpu_core_offset_min(state.core_min_mhz);
            device.set_gpu_core_offset_max(state.core_max_mhz);
            device.set_gpu_core_offset_step(state.core_step_mhz as i32);
            device.set_gpu_core_default_oc(state.core_default_oc_mhz);
            device.set_gpu_mem_offset(state.mem_offset_mhz);
            device.set_gpu_mem_offset_min(state.mem_min_mhz);
            device.set_gpu_mem_offset_max(state.mem_max_mhz);
            device.set_gpu_mem_offset_step(state.mem_step_mhz as i32);
            device.set_gpu_mem_default_oc(state.mem_default_oc_mhz);
        }
        let power_inputs = |state: &Snapshot| {
            (
                state
                    .advanced
                    .custom_power
                    .as_ref()
                    .map(|power| power.limits.clone()),
                state
                    .extensions
                    .as_ref()
                    .and_then(|ext| ext.power_profiles.clone()),
            )
        };
        if !was_connected || previous.map(power_inputs) != Some(power_inputs(&snapshot)) {
            if !was_connected {
                // A (re)connected Agent may hold different profiles: start from the active one.
                self.power_edit = None;
            }
            render_power(
                &device,
                &snapshot,
                &mut self.power_edit,
                &mut self.power_select_name,
                &mut self.profile_draft,
            );
            let help_tip = window.global::<crate::HelpTipState>();
            if help_tip.get_owner() >= 0
                && !device
                    .get_limits()
                    .iter()
                    .any(|row| row.id == help_tip.get_owner())
            {
                help_tip.invoke_dismiss();
            }
        }
        let limits = custom.into_iter().flat_map(|power| &power.limits);
        device.set_has_power_limits(limits.clone().any(|value| !value.limit.is_temperature()));
        device.set_has_thermal_limits(limits.clone().any(|value| value.limit.is_temperature()));

        let advanced = &snapshot.advanced;
        device.set_graphics(
            advanced
                .graphics
                .map_or(-1, |mode| graphics_choice(mode).value),
        );
        if previous.is_none_or(|old| {
            old.advanced.graphics_modes != advanced.graphics_modes
                || old.advanced.graphics != advanced.graphics
        }) {
            let modes = if advanced.graphics_modes.is_empty() && advanced.graphics.is_some() {
                &[GraphicsMode::Hybrid, GraphicsMode::Discrete][..]
            } else {
                &advanced.graphics_modes
            };
            device.set_graphics_modes(model(modes.iter().copied().map(graphics_choice)));
        }
        device.set_graphics_reboot(advanced.graphics_requires_reboot);
        device.set_panel_name(advanced.panel.as_deref().unwrap_or_default().into());
        device.set_hdr_supported(advanced.hdr.is_some());
        device.set_hdr(advanced.hdr.unwrap_or(false));
        device.set_overdrive_supported(advanced.overdrive.is_some());
        device.set_overdrive(advanced.overdrive.unwrap_or(false));
        if previous.is_none_or(|old| old.advanced.discrete_gpu != advanced.discrete_gpu) {
            use legion_common::GpuRuntimeState::*;
            let gpu = advanced.discrete_gpu.as_ref();
            device.set_gpu_state(
                match gpu.map(|gpu| gpu.state) {
                    Some(MonitorConnected) => "独显连接显示器",
                    Some(Active) => "独显活跃",
                    Some(Inactive) => "独显空闲",
                    Some(PoweredOff) => "独显已休眠",
                    Some(Unavailable) => "无法安全读取独显状态",
                    None => "",
                }
                .into(),
            );
            let processes = gpu.and_then(|gpu| gpu.processes.as_ref());
            device.set_gpu_processes_known(processes.is_some());
            device.set_gpu_processes(model(
                processes
                    .into_iter()
                    .flatten()
                    .map(|proc| info(&proc.name, Some(proc.pid), "PID")),
            ));
        }
        device.set_gpu_can_restart(
            advanced.gpu_restart_supported
                && !advanced.graphics_requires_reboot
                && matches!(
                    advanced.graphics,
                    Some(GraphicsMode::Hybrid | GraphicsMode::HybridAuto)
                )
                && advanced.discrete_gpu.as_ref().is_some_and(|gpu| {
                    matches!(
                        gpu.state,
                        legion_common::GpuRuntimeState::Active
                            | legion_common::GpuRuntimeState::Inactive
                    )
                }),
        );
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
        device.set_screen_brightness(
            snapshot
                .advanced
                .screen_brightness
                .as_ref()
                .map_or(-1, |screen| i32::from(screen.percent)),
        );
        if previous.is_none_or(|old| old.advanced.screen_brightness != advanced.screen_brightness) {
            let screen = advanced.screen_brightness.as_ref();
            device.set_screen_levels(model(
                screen
                    .into_iter()
                    .flat_map(|screen| screen.levels.iter().copied().map(i32::from)),
            ));
            let index = screen.and_then(|screen| {
                screen
                    .levels
                    .iter()
                    .position(|level| *level == screen.percent)
            });
            device.set_screen_level_index(index.map_or(0, |index| index as i32));
        }
        device.set_conservation_supported(snapshot.battery_conservation.is_some());
        if previous
            .is_none_or(|old| old.advanced.battery_health != snapshot.advanced.battery_health)
        {
            device.set_battery_readings(model(
                snapshot
                    .advanced
                    .battery_health
                    .as_ref()
                    .into_iter()
                    .flat_map(battery_rows),
            ));
        }
        device.set_conservation(snapshot.battery_conservation.unwrap_or(false));
        device.set_rapid_supported(snapshot.advanced.rapid_charge.is_some());
        device.set_rapid(snapshot.advanced.rapid_charge.unwrap_or(false));
        device.set_always_on_usb(match snapshot.advanced.always_on_usb {
            None => -1,
            Some(AlwaysOnUsbMode::Off) => 0,
            Some(AlwaysOnUsbMode::OnWhenSleeping) => 1,
            Some(AlwaysOnUsbMode::OnAlways) => 2,
        });
        device.set_night_charge_supported(snapshot.advanced.battery_night_charge.is_some());
        device.set_night_charge(snapshot.advanced.battery_night_charge.unwrap_or(false));
        device.set_flip_to_start_supported(snapshot.advanced.flip_to_start.is_some());
        device.set_flip_to_start(snapshot.advanced.flip_to_start.unwrap_or(false));
        device.set_instant_boot(match snapshot.advanced.instant_boot {
            None => -1,
            Some(InstantBootMode::Off) => 0,
            Some(InstantBootMode::AcAdapter) => 1,
            Some(InstantBootMode::UsbPowerDelivery) => 2,
            Some(InstantBootMode::AcAdapterAndUsbPowerDelivery) => 3,
        });
        device.set_fn_lock(snapshot.advanced.fn_lock.map_or(-1, i32::from));
        device.set_win_key_lock(snapshot.advanced.win_key_lock.map_or(-1, i32::from));
        device.set_touchpad_lock(snapshot.advanced.touchpad_lock.map_or(-1, i32::from));
        device.set_touchpad_firmware_lock(
            snapshot.advanced.touchpad_lock_backend
                == Some(legion_common::FeatureBackend::LenovoWmi),
        );
        let host = snapshot
            .extensions
            .as_ref()
            .and_then(|ext| ext.host_settings.as_ref());
        if host
            != previous
                .and_then(|old| old.extensions.as_ref())
                .and_then(|ext| ext.host_settings.as_ref())
        {
            device.set_host_supported(host.is_some());
            let startup = host.and_then(|host| host.lenovo_startup.as_ref());
            device.set_lenovo_startup_known(startup.is_some());
            let startup = startup.map(Vec::as_slice).unwrap_or_default();
            device.set_lenovo_startup_can_pause(startup.iter().any(|item| item.enabled));
            device.set_lenovo_startup_can_resume(startup.iter().any(|item| item.paused_by_us));
            let items = startup
                .iter()
                .map(|item| crate::Info {
                    label: item.label.as_str().into(),
                    value: if item.paused_by_us {
                        "已禁用"
                    } else if item.enabled {
                        "已启用"
                    } else {
                        "未启用"
                    }
                    .into(),
                })
                .collect::<Vec<_>>();
            device.set_lenovo_startup_items(slint::ModelRc::new(slint::VecModel::from(items)));
            device.set_agent_autostart(
                host.and_then(|settings| settings.agent_autostart)
                    .map_or(-1, i32::from),
            );
            use legion_common::AgentAutostartBlocker;
            device.set_agent_autostart_blocker(
                match host.and_then(|settings| settings.agent_autostart_blocker) {
                    Some(AgentAutostartBlocker::NotInstalled) => {
                        "仅安装版支持开机自启，请从已安装的 Legion Rust 启动。"
                    }
                    Some(AgentAutostartBlocker::UnsafeInstall) => {
                        "安装目录权限异常，无法开启开机自启。"
                    }
                    Some(AgentAutostartBlocker::InstallPathUnavailable) => {
                        "无法读取系统安装路径，暂时无法开启开机自启。"
                    }
                    None => "",
                }
                .into(),
            );
            device.set_tray_available(host.is_some_and(|settings| settings.tray_available));
            let rows = host
                .into_iter()
                .flat_map(|settings| &settings.conflict_suites)
                .filter(|suite| suite.installed)
                .filter_map(|suite| {
                    use legion_common::ConflictSuite;
                    let index = ConflictSuite::ALL
                        .iter()
                        .position(|&candidate| candidate == suite.suite)?;
                    let managed = suite.suite != ConflictSuite::FnKeys;
                    let running =
                        !suite.running_services.is_empty() || !suite.running_processes.is_empty();
                    let status = if !managed {
                        if suite.active {
                            "运行中（保留）"
                        } else {
                            "未运行"
                        }
                    } else if running {
                        "运行中"
                    } else {
                        "已停止"
                    };
                    Some(crate::ConflictRow {
                        id: index as i32,
                        name: suite.display_name.as_str().into(),
                        status: status.into(),
                        can_stop: managed && running,
                    })
                })
                .collect::<Vec<_>>();
            device.set_can_stop_all_conflicts(rows.iter().any(|row| row.can_stop));
            device.set_conflict_suites(slint::ModelRc::new(slint::VecModel::from(rows)));
        }
        device.set_logo_supported(snapshot.advanced.logo_light.is_some());
        device.set_logo_enabled(snapshot.advanced.logo_light.unwrap_or(false));
        device.set_keyboard(match snapshot.advanced.keyboard {
            Some(KeyboardKind::FourZone) => 1,
            Some(KeyboardKind::Spectrum) => 2,
            Some(KeyboardKind::White) => 3,
            None => 0,
        });
        device.set_brightness(snapshot.advanced.keyboard_brightness.map_or(-1, i32::from));
        device.set_white_keyboard_max_level(i32::from(
            snapshot
                .advanced
                .white_keyboard_max_level
                .unwrap_or_default(),
        ));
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
                sync_model(
                    &device.get_plugins(),
                    extensions
                        .plugins
                        .iter()
                        .flatten()
                        .map(|plugin| {
                            let sidebar_view = extensions.plugin_ui.iter().find(|view| {
                                view.plugin_id == plugin.id && view.slot == UiSlot::Sidebar
                            });
                            PluginRow {
                                id: plugin.id.as_str().into(),
                                enabled: plugin.enabled,
                                can_enable: plugin.can_enable,
                                trust: if plugin.trust_tier.as_deref() == Some("development") {
                                    "本地开发插件".into()
                                } else {
                                    "".into()
                                },
                                permissions: if !plugin.can_enable {
                                    "清单未授权执行".into()
                                } else if plugin.permissions.is_empty() {
                                    "未申请设备权限".into()
                                } else {
                                    plugin.permissions.join("、").into()
                                },
                                has_sidebar_view: sidebar_view.is_some(),
                                sidebar_view_id: sidebar_view
                                    .map(|view| view.id.as_str())
                                    .unwrap_or_default()
                                    .into(),
                            }
                        })
                        .collect(),
                    |next| device.set_plugins(next),
                );
                device.set_plugin_log(model(
                    extensions
                        .plugin_log
                        .iter()
                        .map(|entry| entry.as_str().into()),
                ));
                sync_plugin_ui(&device, &extensions.plugin_ui);
            } else {
                device.set_plugins_configured(!snapshot.active_plugins.is_empty());
                sync_model(
                    &device.get_plugins(),
                    snapshot
                        .active_plugins
                        .iter()
                        .map(|id| PluginRow {
                            id: id.as_str().into(),
                            enabled: true,
                            can_enable: false,
                            permissions: "已加载".into(),
                            trust: "".into(),
                            has_sidebar_view: false,
                            sidebar_view_id: "".into(),
                        })
                        .collect(),
                    |next| device.set_plugins(next),
                );
                device.set_plugin_log(model([]));
                clear_plugin_ui(&device);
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
            Page::Gpu if !device.get_display_visible() => device.set_page(Page::Dashboard),
            Page::Battery if !device.get_battery_visible() => device.set_page(Page::Dashboard),
            Page::Keyboard if !device.get_keyboard_visible() => device.set_page(Page::Dashboard),
            Page::PluginView if device.get_active_plugin_view().plugin_id.is_empty() => {
                device.set_page(Page::Dashboard);
            }
            _ => {}
        }
        self.latest = Some(snapshot);
    }

    pub(crate) fn open_plugin_view(&self, window: &AppWindow, plugin_id: &str, view_id: &str) {
        let Some(contribution) = self
            .latest
            .as_ref()
            .and_then(|snapshot| snapshot.extensions.as_ref())
            .and_then(|extensions| {
                extensions.plugin_ui.iter().find(|item| {
                    item.slot == UiSlot::Sidebar
                        && item.plugin_id == plugin_id
                        && item.id == view_id
                })
            })
        else {
            return;
        };
        let device = window.global::<Device>();
        device.set_active_plugin_id(contribution.plugin_id.as_str().into());
        device.set_active_plugin_view_id(contribution.id.as_str().into());
        device.set_active_plugin_title(contribution.title.as_str().into());
        device.set_active_plugin_view(to_section_item(contribution));
        device.set_page(Page::PluginView);
    }
}

pub(crate) fn clear_plugin_ui(device: &Device<'_>) {
    sync_plugin_ui(device, &[]);
}

fn sync_plugin_ui(device: &Device<'_>, contributions: &[UiContribution]) {
    let nav_items: Vec<PluginNavItem> = contributions
        .iter()
        .filter(|item| item.slot == UiSlot::Sidebar)
        .map(|item| PluginNavItem {
            plugin_id: item.plugin_id.as_str().into(),
            view_id: item.id.as_str().into(),
            title: item.title.as_str().into(),
            symbol: plugin_icon_symbol(item.icon.as_deref()).into(),
        })
        .collect();
    sync_model(&device.get_plugin_nav_items(), nav_items, |next| {
        device.set_plugin_nav_items(next)
    });
    sync_sections_model(
        &device.get_slot_dashboard_sections(),
        contributions,
        UiSlot::Dashboard,
        |next| device.set_slot_dashboard_sections(next),
    );
    sync_sections_model(
        &device.get_slot_performance_sections(),
        contributions,
        UiSlot::Performance,
        |next| device.set_slot_performance_sections(next),
    );
    sync_sections_model(
        &device.get_slot_gpu_sections(),
        contributions,
        UiSlot::Gpu,
        |next| device.set_slot_gpu_sections(next),
    );
    sync_sections_model(
        &device.get_slot_battery_sections(),
        contributions,
        UiSlot::Battery,
        |next| device.set_slot_battery_sections(next),
    );
    sync_sections_model(
        &device.get_slot_keyboard_sections(),
        contributions,
        UiSlot::Keyboard,
        |next| device.set_slot_keyboard_sections(next),
    );
    sync_sections_model(
        &device.get_slot_automation_sections(),
        contributions,
        UiSlot::Automation,
        |next| device.set_slot_automation_sections(next),
    );
    sync_sections_model(
        &device.get_slot_game_discovery_sections(),
        contributions,
        UiSlot::GameSchedulerDiscovery,
        |next| device.set_slot_game_discovery_sections(next),
    );

    let active_plugin = device.get_active_plugin_id();
    let active_view = device.get_active_plugin_view_id();
    let matched = contributions.iter().find(|item| {
        item.slot == UiSlot::Sidebar
            && item.plugin_id == active_plugin.as_str()
            && item.id == active_view.as_str()
    });
    if let Some(contribution) = matched {
        if device.get_active_plugin_title() != contribution.title.as_str() {
            device.set_active_plugin_title(contribution.title.as_str().into());
        }
        let current = device.get_active_plugin_view();
        if !sync_section_in_place(&current, contribution) {
            device.set_active_plugin_view(to_section_item(contribution));
        }
    } else {
        if !active_plugin.is_empty() {
            device.set_active_plugin_id("".into());
        }
        if !active_view.is_empty() {
            device.set_active_plugin_view_id("".into());
        }
        if !device.get_active_plugin_title().is_empty() {
            device.set_active_plugin_title("".into());
        }
        if !device.get_active_plugin_view().plugin_id.is_empty() {
            device.set_active_plugin_view(PluginSectionItem::default());
        }
        if device.get_page() == Page::PluginView {
            device.set_page(Page::Dashboard);
        }
    }
    crate::release_controls::refresh_action_links(device);
}

fn sync_sections_model(
    current: &ModelRc<PluginSectionItem>,
    contributions: &[UiContribution],
    slot: UiSlot,
    set: impl FnOnce(ModelRc<PluginSectionItem>),
) {
    let items: Vec<&UiContribution> = contributions
        .iter()
        .filter(|item| item.slot == slot)
        .collect();
    if let Some(vec_model) = current
        .as_any()
        .downcast_ref::<VecModel<PluginSectionItem>>()
    {
        let old_len = vec_model.row_count();
        let new_len = items.len();
        let common = old_len.min(new_len);
        for (index, contribution) in items.iter().take(common).enumerate() {
            if let Some(existing) = vec_model.row_data(index)
                && sync_section_in_place(&existing, contribution)
            {
                continue;
            }
            vec_model.set_row_data(index, to_section_item(contribution));
        }
        if new_len > old_len {
            for contribution in items.into_iter().skip(old_len) {
                vec_model.push(to_section_item(contribution));
            }
        } else if old_len > new_len {
            for index in (new_len..old_len).rev() {
                vec_model.remove(index);
            }
        }
        return;
    }
    set(model(items.into_iter().map(to_section_item)));
}

fn sync_section_in_place(existing: &PluginSectionItem, contribution: &UiContribution) -> bool {
    let summary = contribution.summary.as_deref().unwrap_or_default();
    if existing.plugin_id != contribution.plugin_id.as_str()
        || existing.view_id != contribution.id.as_str()
        || existing.title != contribution.title.as_str()
        || existing.summary != summary
    {
        return false;
    }
    let Some(controls) = existing
        .controls
        .as_any()
        .downcast_ref::<VecModel<PluginControlItem>>()
    else {
        return false;
    };
    let old_len = controls.row_count();
    let new_len = contribution.controls.len();
    let common = old_len.min(new_len);
    for (index, next_control) in contribution.controls.iter().take(common).enumerate() {
        let mut next = to_control_item(next_control);
        if let Some(prev) = controls.row_data(index) {
            if prev.kind == next.kind {
                if prev.options.iter().eq(next.options.iter())
                    && prev.option_values.iter().eq(next.option_values.iter())
                {
                    next.options = prev.options.clone();
                    next.option_values = prev.option_values.clone();
                }
                if prev.directories.iter().eq(next.directories.iter()) {
                    next.directories = prev.directories.clone();
                }
            }
            if prev == next {
                continue;
            }
        }
        controls.set_row_data(index, next);
    }
    if new_len > old_len {
        for next_control in contribution.controls.iter().skip(old_len) {
            controls.push(to_control_item(next_control));
        }
    } else if old_len > new_len {
        for index in (new_len..old_len).rev() {
            controls.remove(index);
        }
    }
    true
}

fn to_section_item(contribution: &UiContribution) -> PluginSectionItem {
    PluginSectionItem {
        plugin_id: contribution.plugin_id.as_str().into(),
        view_id: contribution.id.as_str().into(),
        title: contribution.title.as_str().into(),
        summary: contribution.summary.as_deref().unwrap_or_default().into(),
        controls: model(contribution.controls.iter().map(to_control_item)),
    }
}

fn to_control_item(control: &UiControl) -> PluginControlItem {
    match control {
        UiControl::Toggle {
            id,
            label,
            description,
            value,
            enabled,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "toggle".into(),
            label: label.as_str().into(),
            description: description.as_deref().unwrap_or_default().into(),
            bool_value: *value,
            enabled: *enabled,
            ..Default::default()
        },
        UiControl::Select {
            id,
            label,
            description,
            options,
            value,
            enabled,
        } => {
            let option_index = options
                .iter()
                .position(|opt| opt.value == *value)
                .unwrap_or(0) as i32;
            PluginControlItem {
                id: id.as_str().into(),
                kind: "select".into(),
                label: label.as_str().into(),
                description: description.as_deref().unwrap_or_default().into(),
                options: model(options.iter().map(|opt| opt.label.as_str().into())),
                option_values: model(options.iter().map(|opt| opt.value.as_str().into())),
                option_index,
                enabled: *enabled,
                ..Default::default()
            }
        }
        UiControl::Slider {
            id,
            label,
            description,
            min,
            max,
            step,
            value,
            unit,
            enabled,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "slider".into(),
            label: label.as_str().into(),
            description: description.as_deref().unwrap_or_default().into(),
            int_value: *value,
            min_value: *min,
            max_value: *max,
            step_value: *step,
            unit: unit.as_deref().unwrap_or_default().into(),
            enabled: *enabled,
            ..Default::default()
        },
        UiControl::Button {
            id,
            label,
            description,
            danger,
            confirm_text,
            enabled,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "button".into(),
            label: label.as_str().into(),
            description: description.as_deref().unwrap_or_default().into(),
            confirm_text: confirm_text.as_deref().unwrap_or_default().into(),
            danger: *danger,
            enabled: *enabled,
            ..Default::default()
        },
        UiControl::Input {
            id,
            label,
            description,
            placeholder,
            value,
            max_len,
            enabled,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "input".into(),
            label: label.as_str().into(),
            description: description.as_deref().unwrap_or_default().into(),
            text_value: value.as_str().into(),
            placeholder: placeholder.as_deref().unwrap_or_default().into(),
            max_len: i32::from(*max_len),
            enabled: *enabled,
            ..Default::default()
        },
        UiControl::Progress {
            id,
            label,
            detail,
            value,
            tone,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "progress".into(),
            label: label.as_str().into(),
            text_value: detail.as_deref().unwrap_or_default().into(),
            int_value: i32::from(*value),
            tone: tone.as_str().into(),
            enabled: true,
            ..Default::default()
        },
        UiControl::DirectoryList {
            id,
            label,
            description,
            items,
            enabled,
        } => PluginControlItem {
            id: id.as_str().into(),
            kind: "directory_list".into(),
            label: label.as_str().into(),
            description: description.as_deref().unwrap_or_default().into(),
            directories: model(items.iter().map(|entry| crate::LibraryDirectory {
                path: entry.path.as_str().into(),
                enabled: entry.enabled,
            })),
            enabled: *enabled,
            ..Default::default()
        },
        UiControl::Text { id, label, text } => PluginControlItem {
            id: id.as_str().into(),
            kind: "text".into(),
            label: label.as_deref().unwrap_or_default().into(),
            text_value: text.as_str().into(),
            enabled: true,
            ..Default::default()
        },
        UiControl::Badge { id, label, tone } => PluginControlItem {
            id: id.as_str().into(),
            kind: "badge".into(),
            label: label.as_str().into(),
            tone: tone.as_str().into(),
            enabled: true,
            ..Default::default()
        },
    }
}

fn plugin_icon_symbol(icon: Option<&str>) -> &'static str {
    match icon {
        Some("spark") => "\u{E734}",
        Some("sliders") => "\u{E9E9}",
        Some("bolt") => "\u{E945}",
        Some("gauge") => "\u{E9D9}",
        Some("battery") => "\u{E8BE}",
        Some("keyboard") => "\u{E765}",
        Some("display") => "\u{E7F4}",
        Some("shield") => "\u{EA18}",
        Some("game") => "\u{E7FC}",
        _ => "\u{EA86}",
    }
}

pub(crate) fn show_game_status(device: &Device, status: Option<&GameSchedulerStatus>) {
    let Some(status) = status else {
        device.set_game_live(GameLive::default());
        return;
    };
    let (phase, badge) = match status.phase {
        GameSchedulerPhase::Disabled => ("未启用".into(), String::new()),
        GameSchedulerPhase::Idle => ("空闲".into(), String::new()),
        GameSchedulerPhase::Active => ("游戏中".into(), "游戏中".into()),
        GameSchedulerPhase::RestorePending { remaining_secs } => (
            format!("等待恢复 · {remaining_secs} 秒"),
            format!("{remaining_secs} 秒后恢复"),
        ),
        GameSchedulerPhase::PausedByUser => ("用户已暂停".into(), "调度暂停".into()),
    };
    device.set_game_live(GameLive {
        supported: true,
        active: !status.active_games.is_empty()
            || matches!(
                status.phase,
                GameSchedulerPhase::Active | GameSchedulerPhase::RestorePending { .. }
            ),
        enabled: status.enabled,
        paused: status.paused,
        power_blocked: status.power_blocked,
        phase: phase.into(),
        badge: badge.into(),
        memory: status
            .last_memory_reclaimed_mb
            .map_or_else(|| "—".into(), |mb| format!("{mb} MB").into()),
        profile: status
            .active_profile_name
            .as_deref()
            .unwrap_or_default()
            .into(),
        games: model(
            status
                .active_games
                .iter()
                .map(|game| format_game_label(&game.display_name, &game.executable)),
        ),
        events: model(
            status
                .recent_events
                .iter()
                .rev()
                .map(|event| event.as_str().into()),
        ),
    });
}

pub(crate) fn format_game_label(display_name: &str, executable: &str) -> SharedString {
    let stem = executable
        .strip_suffix(".exe")
        .or_else(|| executable.strip_suffix(".EXE"))
        .unwrap_or(executable);
    if display_name.eq_ignore_ascii_case(executable) || display_name.eq_ignore_ascii_case(stem) {
        display_name.into()
    } else {
        format!("{display_name} · {executable}").into()
    }
}

fn graphics_choice(mode: GraphicsMode) -> Choice {
    let (value, label) = match mode {
        GraphicsMode::Hybrid => (0, "混合显卡"),
        GraphicsMode::Discrete => (1, "独显直连"),
        GraphicsMode::HybridIGpuOnly => (2, "仅核显"),
        GraphicsMode::HybridAuto => (3, "自动混合"),
    };
    Choice {
        value,
        label: label.into(),
    }
}

fn battery_rows(health: &BatteryHealth) -> Vec<Info> {
    let mut rows = Vec::new();
    if let Some((full, design)) = health.full_charge_mwh.zip(health.designed_mwh)
        && design > 0
    {
        rows.push(info(
            "健康度",
            Some(format!(
                "{:.1}",
                f64::from(full) * 100.0 / f64::from(design)
            )),
            "%",
        ));
    }
    if let Some(capacity) = health.full_charge_mwh {
        rows.push(info(
            "满充容量",
            Some(format!("{:.1}", f64::from(capacity) / 1000.0)),
            "Wh",
        ));
    }
    if let Some(capacity) = health.designed_mwh {
        rows.push(info(
            "设计容量",
            Some(format!("{:.1}", f64::from(capacity) / 1000.0)),
            "Wh",
        ));
    }
    if let Some(temp) = health.temp_deci_c {
        rows.push(info(
            "电池温度",
            Some(format!("{:.1}", f64::from(temp) / 10.0)),
            "°C",
        ));
    }
    if let Some(date) = health.manufacture_date.as_deref() {
        rows.push(info("出厂日期", Some(date), ""));
    }
    if let Some(date) = health.first_use_date.as_deref() {
        rows.push(info("首用日期", Some(date), ""));
    }
    if let Some(cycles) = health.cycle_count {
        rows.push(info("循环次数", Some(cycles), "次"));
    }
    if let Some(rate) = health.rate_mw {
        let label = match rate.cmp(&0) {
            std::cmp::Ordering::Greater => "充电功率",
            std::cmp::Ordering::Less => "放电功率",
            std::cmp::Ordering::Equal => "充放电功率",
        };
        rows.push(info(
            label,
            Some(format!("{:.1}", f64::from(rate.unsigned_abs()) / 1000.0)),
            "W",
        ));
    }
    rows
}

pub(crate) fn show_dashboard(device: &Device<'_>, sample: Telemetry) {
    device.set_cpu_metric(metric(
        "CPU",
        reading(sample.cpu_celsius, "°C"),
        sample.cpu_percent,
        "",
        [
            info("利用率", sample.cpu_percent, "%"),
            info("实时频率", sample.cpu_mhz, "MHz"),
        ],
    ));
    device.set_gpu_metric(metric(
        "GPU",
        reading(sample.gpu_celsius, "°C"),
        sample.gpu_percent,
        "",
        [
            info("利用率", sample.gpu_percent, "%"),
            info("核心频率", sample.gpu_mhz, "MHz"),
        ],
    ));
    let memory_usage = match (sample.memory_used_mb, sample.memory_total_mb) {
        (Some(used), Some(total)) if total > 0 => Some(format!(
            "{:.1} / {:.1}",
            f64::from(used) / 1024.0,
            f64::from(total) / 1024.0
        )),
        _ => None,
    };
    device.set_memory_metric(metric(
        "内存",
        reading(sample.memory_percent, "%"),
        sample.memory_percent,
        "",
        [
            info("已用容量", memory_usage, "GB"),
            info("运行频率", sample.memory_mhz, "MHz"),
        ],
    ));
    let rpm =
        |speed: Option<u32>| speed.map_or_else(|| "—".into(), |value| value.to_string().into());
    device.set_fan1_rpm(rpm(sample.fan1_rpm));
    device.set_fan2_rpm(rpm(sample.fan2_rpm));
}

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from_iter(items)))
}

fn limit_id(limit: PowerLimit) -> i32 {
    PowerLimit::ALL
        .iter()
        .position(|&key| key == limit)
        .expect("known limit") as i32
}

/// Shows the edited profile's values on the sliders and refreshes the profile pickers.
/// Unsaved drafts survive only while the same profile is edited and its saved value is unchanged.
pub(crate) fn render_power(
    device: &Device,
    snapshot: &Snapshot,
    edit: &mut Option<String>,
    select_name: &mut Option<String>,
    draft: &mut ProfileDraft,
) {
    let profiles = snapshot
        .extensions
        .as_ref()
        .and_then(|ext| ext.power_profiles.clone())
        .unwrap_or_default();
    if let Some(name) = select_name.take() {
        match profiles
            .profiles
            .iter()
            .find(|profile| profile.name == name)
        {
            Some(profile) => *edit = Some(profile.id.clone()),
            None => *select_name = Some(name),
        }
    }
    let previous_edit = edit.clone();
    let profile = edit
        .as_deref()
        .and_then(|id| profiles.find(id))
        .or_else(|| profiles.active_profile());
    *edit = profile.map(|profile| profile.id.clone());
    let same_profile = previous_edit.is_some() && previous_edit == *edit;
    let index = |id: Option<&str>| {
        id.and_then(|id| {
            profiles
                .profiles
                .iter()
                .position(|profile| profile.id == id)
        })
        .map_or(-1, |index| index as i32)
    };
    sync_model(
        &device.get_power_profile_names(),
        profiles
            .profiles
            .iter()
            .map(|profile| SharedString::from(profile.name.as_str()))
            .collect(),
        |next| device.set_power_profile_names(next),
    );
    device.set_power_active_index(index(
        profiles.active_profile().map(|profile| profile.id.as_str()),
    ));
    device.set_power_edit_index(index(edit.as_deref()));
    device.set_power_edit_is_default(
        edit.as_deref() == Some(legion_common::DEFAULT_POWER_PROFILE_ID),
    );

    let limits = snapshot
        .advanced
        .custom_power
        .as_ref()
        .map_or(&[][..], |power| &power.limits[..]);
    let resolved = legion_common::resolve_power_profile(profile, limits);
    device.set_power_adjusted_count(resolved.iter().filter(|value| value.adjusted).count() as i32);
    let pending = device.get_limits().iter().collect::<Vec<_>>();
    let mut dropped = false;
    let rows = limits
        .iter()
        .zip(&resolved)
        .map(|(value, resolved)| {
            let id = limit_id(value.limit);
            let watts = resolved.setting.watts as i32;
            let steps = value
                .steps
                .iter()
                .map(|&step| step as i32)
                .collect::<Vec<_>>();
            let previous_row = pending.iter().find(|row| row.id == id);
            let draft = previous_row
                .filter(|row| same_profile && row.watts == watts)
                .and_then(|row| u32::try_from(row.draft).ok())
                .filter(|&draft| value.accepts(draft))
                .map(|draft| draft as i32)
                .unwrap_or(watts);
            dropped |= same_profile
                && previous_row.is_some_and(|row| row.draft != row.watts && row.draft != draft);
            let current_choices = previous_row
                .map(|row| row.choices.clone())
                .unwrap_or_default();
            let mut choices = current_choices.clone();
            let choice_index = choice_index(&steps, draft);
            sync_model(&current_choices, steps, |next| choices = next);
            PowerControl {
                name: value.limit.name().into(),
                help: value.limit.description().into(),
                unit: value.limit.unit().into(),
                thermal: value.limit.is_temperature(),
                gpu: value.limit.is_gpu(),
                choice_index,
                choices,
                id,
                watts,
                draft,
                low: value.min_watts as i32,
                high: value.max_watts as i32,
                step: value.step_watts as i32,
            }
        })
        .collect::<Vec<_>>();
    if dropped {
        device.set_notice("配置已在其他位置更新，未保存的相关改动已撤销。".into());
    }
    if !same_profile {
        draft.fan = None;
        draft.plan = None;
    }
    render_profile_extras(device, snapshot, profile, draft);
    set_power_rows(device, rows);
}

/// Firmware fan entries to show, one per fan, preferring the sensor whose ten points are all
/// real temperatures (127 °C marks an unused point).
fn chart_fans(snapshot: &Snapshot) -> Vec<&legion_common::FirmwareFan> {
    let mut fans: Vec<&legion_common::FirmwareFan> = Vec::new();
    let unused =
        |fan: &legion_common::FirmwareFan| fan.temperatures.iter().filter(|&&t| t >= 127).count();
    for fan in snapshot
        .advanced
        .custom_power
        .iter()
        .flat_map(|power| &power.firmware_fans)
        .filter(|fan| fan.speeds.len() >= 10 && fan.temperatures.len() >= 10)
    {
        match fans.iter_mut().find(|known| known.fan == fan.fan) {
            Some(known) if unused(fan) < unused(known) => *known = fan,
            Some(_) => {}
            None => fans.push(fan),
        }
    }
    fans.sort_by_key(|fan| fan.fan);
    fans
}

/// Level (1-10) -> percentage of the fan's top speed. Without firmware data, 10% per level.
fn fan_percents(fan: Option<&legion_common::FirmwareFan>) -> [i32; 10] {
    let mut percents = std::array::from_fn(|i| (i as i32 + 1) * 10);
    if let Some(fan) = fan {
        let top = fan
            .speeds
            .iter()
            .copied()
            .max()
            .unwrap_or(0)
            .max(fan.max_speed);
        if top > 0 {
            for (percent, speed) in percents.iter_mut().zip(&fan.speeds) {
                *percent = (i32::from(*speed) * 100 + i32::from(top) / 2) / i32::from(top);
            }
        }
    }
    percents
}

pub(crate) fn fan_mode_index(fan: &ProfileFan) -> i32 {
    match fan {
        ProfileFan::FirmwareDefault => 0,
        ProfileFan::Table { .. } => 1,
        ProfileFan::FullSpeed => 2,
    }
}

/// Plans offered for a profile: "不切换" plus Lenovo's installed plans (and the stored plan,
/// marked, if it is no longer installed).
pub(crate) fn plan_options(snapshot: &Snapshot, current: PowerPlan) -> Vec<PowerPlan> {
    let available = snapshot
        .extensions
        .as_ref()
        .map_or(&[][..], |ext| &ext.power_plans[..]);
    let mut options = vec![PowerPlan::Keep];
    options.extend(
        PowerPlan::LENOVO
            .into_iter()
            .filter(|plan| available.contains(plan) || *plan == current),
    );
    options
}

/// Fan chart and power plan of the edited profile, plus their unsaved-change count.
pub(crate) fn render_profile_extras(
    device: &Device,
    snapshot: &Snapshot,
    profile: Option<&legion_common::PowerProfile>,
    draft: &mut ProfileDraft,
) {
    let saved_fan = profile.map(|profile| profile.fan).unwrap_or_default();
    let saved_plan = profile
        .map(|profile| profile.power_plan)
        .unwrap_or_default();
    if draft.fan == Some(saved_fan) {
        draft.fan = None;
    }
    if draft.plan == Some(saved_plan) {
        draft.plan = None;
    }
    let fan = draft.fan.unwrap_or(saved_fan);
    let plan = draft.plan.unwrap_or(saved_plan);
    device.set_power_extra_dirty(i32::from(draft.fan.is_some()) + i32::from(draft.plan.is_some()));

    let power = snapshot.advanced.custom_power.as_ref();
    device.set_fan_supported(
        power.is_some_and(|power| power.fan_table.is_some() || power.fan_full_speed.is_some()),
    );
    let fans = chart_fans(snapshot);
    draft.sensor = draft.sensor.min(fans.len().saturating_sub(1));
    let shown = fans.get(draft.sensor).copied();
    sync_model(
        &device.get_fan_sensors(),
        fans.iter()
            .map(|fan| {
                SharedString::from(match fan.fan {
                    1 => "处理器风扇".to_owned(),
                    2 => "显卡风扇".to_owned(),
                    other => format!("风扇 {other}"),
                })
            })
            .collect(),
        |next| device.set_fan_sensors(next),
    );
    device.set_fan_sensor(draft.sensor as i32);
    let percents = fan_percents(shown);
    sync_model(&device.get_fan_percents(), percents.to_vec(), |next| {
        device.set_fan_percents(next)
    });
    sync_model(
        &device.get_fan_temps(),
        (0..10)
            .map(|i| {
                SharedString::from(match shown.map(|fan| fan.temperatures[i]) {
                    Some(t) if t < 127 => format!("{t}°"),
                    Some(_) => "—".to_owned(),
                    None => format!("#{}", i + 1),
                })
            })
            .collect(),
        |next| device.set_fan_temps(next),
    );
    let levels = match fan {
        ProfileFan::Table { levels } => levels,
        _ => legion_common::DEFAULT_FAN_TABLE,
    };
    sync_model(
        &device.get_fan_levels(),
        levels.iter().map(|&level| i32::from(level)).collect(),
        |next| device.set_fan_levels(next),
    );
    device.set_fan_mode(fan_mode_index(&fan));
    let curve: Vec<i32> = match fan {
        ProfileFan::FullSpeed => vec![100; 10],
        _ => levels
            .iter()
            .map(|&level| percents[usize::from(level.clamp(1, 10)) - 1])
            .collect(),
    };
    sync_model(&device.get_fan_curve(), curve, |next| {
        device.set_fan_curve(next)
    });
    device.set_fan_hint(draft.hint.as_str().into());

    let options = plan_options(snapshot, plan);
    let installed = snapshot
        .extensions
        .as_ref()
        .map_or(&[][..], |ext| &ext.power_plans[..]);
    sync_model(
        &device.get_power_plan_options(),
        options
            .iter()
            .map(|option| {
                if *option == PowerPlan::Keep || installed.contains(option) {
                    SharedString::from(option.label())
                } else {
                    SharedString::from(format!("{}（未安装）", option.label()))
                }
            })
            .collect(),
        |next| device.set_power_plan_options(next),
    );
    device.set_power_plan_index(
        options
            .iter()
            .position(|option| *option == plan)
            .map_or(0, |index| index as i32),
    );
    let profiles = snapshot
        .extensions
        .as_ref()
        .and_then(|ext| ext.power_profiles.as_ref());
    device.set_link_power_plans(profiles.is_none_or(|profiles| profiles.link_power_plans));
    device.set_link_power_plans_supported(!installed.is_empty() && profiles.is_some());
}

/// Recounts unsaved changes after a fan or power plan edit.
pub(crate) fn refresh_power_dirty(device: &Device) {
    let rows = device.get_limits().iter().collect();
    set_power_rows(device, rows);
}

/// Sets one curve point and keeps the curve non-decreasing by moving neighbours along.
pub(crate) fn set_fan_level(levels: &mut [u16; 10], index: usize, level: i32) {
    let Some(&floor) = legion_common::MIN_FAN_TABLE.get(index) else {
        return;
    };
    let level = level.clamp(i32::from(floor), i32::from(legion_common::MAX_FAN_LEVEL)) as u16;
    levels[index] = level;
    for later in &mut levels[index + 1..] {
        *later = (*later).max(level);
    }
    for earlier in &mut levels[..index] {
        *earlier = (*earlier).min(level);
    }
}

/// The level whose percentage is closest to `percent` (ties pick the lower level).
pub(crate) fn nearest_level(percents: &[i32], percent: f32) -> i32 {
    percents
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            ((**a as f32) - percent)
                .abs()
                .total_cmp(&((**b as f32) - percent).abs())
        })
        .map_or(1, |(index, _)| index as i32 + 1)
}

fn choice_index(steps: &[i32], value: i32) -> i32 {
    steps
        .iter()
        .position(|&step| step == value)
        .unwrap_or_default() as i32
}

/// Publishes the power rows to the flat list and to the 处理器 / 显卡 groups.
pub(crate) fn set_power_rows(device: &Device, rows: Vec<PowerControl>) {
    let group = |gpu: bool, thermal: bool| {
        rows.iter()
            .filter(|row| row.gpu == gpu && row.thermal == thermal)
            .cloned()
            .collect::<Vec<_>>()
    };
    sync_model(
        &device.get_cpu_power_limits(),
        group(false, false),
        |next| device.set_cpu_power_limits(next),
    );
    sync_model(
        &device.get_cpu_thermal_limits(),
        group(false, true),
        |next| device.set_cpu_thermal_limits(next),
    );
    sync_model(&device.get_gpu_power_limits(), group(true, false), |next| {
        device.set_gpu_power_limits(next)
    });
    sync_model(
        &device.get_gpu_thermal_limits(),
        group(true, true),
        |next| device.set_gpu_thermal_limits(next),
    );
    device.set_power_dirty_count(
        rows.iter().filter(|row| row.draft != row.watts).count() as i32
            + device.get_power_extra_dirty(),
    );
    sync_model(&device.get_limits(), rows, |next| device.set_limits(next));
}

/// Moves one slider without applying it. Rows are edited in place so a drag is not interrupted.
pub(crate) fn set_power_draft(device: &Device, id: i32, value: i32) {
    if !device.get_power_editable() {
        return;
    }
    let mut rows = device.get_limits().iter().collect::<Vec<_>>();
    let Some(row) = rows.iter_mut().find(|row| row.id == id) else {
        return;
    };
    let steps = row.choices.iter().collect::<Vec<_>>();
    let valid = (row.low..=row.high).contains(&value)
        && if row.step == 0 {
            steps.contains(&value)
        } else {
            row.step > 0 && (i64::from(value) - i64::from(row.low)) % i64::from(row.step) == 0
        };
    if !valid || row.draft == value {
        return;
    }
    row.draft = value;
    row.choice_index = choice_index(&steps, value);
    set_power_rows(device, rows);
}

pub(crate) fn reset_power_drafts(device: &Device) {
    let rows = device
        .get_limits()
        .iter()
        .map(|mut row| {
            row.draft = row.watts;
            row.choice_index = choice_index(&row.choices.iter().collect::<Vec<_>>(), row.watts);
            row
        })
        .collect();
    set_power_rows(device, rows);
}

/// Every row's shown value (edited or not), used when Custom mode has to be activated first.
pub(crate) fn power_values(device: &Device) -> Vec<legion_common::PowerSetting> {
    device
        .get_limits()
        .iter()
        .filter_map(|row| {
            Some(legion_common::PowerSetting {
                limit: *PowerLimit::ALL.get(usize::try_from(row.id).ok()?)?,
                watts: u32::try_from(row.draft).ok()?,
            })
        })
        .collect()
}

/// Unapplied slider values.
#[cfg(test)]
pub(crate) fn power_drafts(device: &Device) -> Vec<legion_common::PowerSetting> {
    device
        .get_limits()
        .iter()
        .filter(|row| row.draft != row.watts)
        .filter_map(|row| {
            Some(legion_common::PowerSetting {
                limit: *PowerLimit::ALL.get(usize::try_from(row.id).ok()?)?,
                watts: u32::try_from(row.draft).ok()?,
            })
        })
        .collect()
}

pub(crate) fn sync_model<T: Clone + PartialEq + 'static>(
    current: &ModelRc<T>,
    next: Vec<T>,
    set: impl FnOnce(ModelRc<T>),
) {
    if let Some(vec_model) = current.as_any().downcast_ref::<VecModel<T>>() {
        let old_len = vec_model.row_count();
        let new_len = next.len();
        let common = old_len.min(new_len);
        for (index, item) in next.iter().take(common).enumerate() {
            if vec_model.row_data(index).as_ref() != Some(item) {
                vec_model.set_row_data(index, item.clone());
            }
        }
        if new_len > old_len {
            for item in next.into_iter().skip(old_len) {
                vec_model.push(item);
            }
        } else if old_len > new_len {
            for index in (new_len..old_len).rev() {
                vec_model.remove(index);
            }
        }
        return;
    }
    set(model(next));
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
    value.map_or_else(
        || "—".into(),
        |value| {
            if unit.is_empty() {
                value.to_string().into()
            } else {
                format!("{value} {unit}").into()
            }
        },
    )
}

// Read-only interpretation of the AMD table observed on LPCN65WW. Never feed
// these values into CpuOcControl, which represents a validated integer grid.
fn cpu_oc_range(row: &CpuOcFirmwareRow) -> Info {
    let (name, unit) = row.label();
    let display = if let Some([min, max, default, preset]) = row.amd_pbo_values() {
        format!("{min} 至 {max} {unit}    出厂 {default}    预设 {preset}（浮点解读）")
    } else {
        format!(
            "原始范围 {:#010X} 至 {:#010X}    出厂 {:#010X}    预设 {:#010X}",
            row.min_value, row.max_value, row.default_value, row.oc_value
        )
    };
    info(&name, Some(display), "")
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
        DriverStatus::Ready => "正常",
        DriverStatus::Unavailable => "未安装",
        DriverStatus::AccessDenied => "无权限",
        DriverStatus::Failed => "异常",
    }
}
