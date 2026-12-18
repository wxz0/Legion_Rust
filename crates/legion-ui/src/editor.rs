use std::{cell::RefCell, rc::Rc};

use legion_common::{
    AdvancedAction, AutomationConfig, AutomationRule, ControlAction, Extensions, GraphicsMode,
    PerformanceMode, Snapshot, Trigger,
};
use slint::{ComponentHandle, SharedString};

use crate::{
    AppWindow, Device, RuleFields, RuleRow,
    bindings::{ViewState, model},
};

const TRIGGERS: [(Trigger, &str); 10] = [
    (Trigger::Startup, "Agent 启动"),
    (Trigger::Suspend, "进入休眠"),
    (Trigger::Resume, "休眠唤醒"),
    (Trigger::OnAc, "接通电源"),
    (Trigger::OnBattery, "使用电池"),
    (Trigger::ThermalModeChanged, "性能模式变化"),
    (Trigger::DisplayChanged, "显示配置变化"),
    (Trigger::Temperature, "GPU 温度阈值"),
    (Trigger::GameStarted, "进程启动"),
    (Trigger::GameStopped, "进程退出"),
];

pub(crate) fn brightness_choices(levels: &[u8]) -> Vec<u8> {
    let mut choices: Vec<_> = [25u8, 50, 75, 100]
        .into_iter()
        .filter_map(|target| {
            levels
                .iter()
                .copied()
                .filter(|level| (1..=100).contains(level))
                .min_by_key(|level| (target.abs_diff(*level), *level))
        })
        .collect();
    choices.dedup();
    choices
}

#[derive(Default)]
pub struct Editor {
    rules: Vec<AutomationRule>,
    published: Vec<AutomationRule>,
    revision: u32,
    published_revision: Option<u32>,
    selected: Option<usize>,
    options: Vec<ControlAction>,
}

impl Editor {
    pub fn sync(&mut self, window: &AppWindow, snapshot: &Snapshot) {
        let device = window.global::<Device>();
        let extensions = snapshot.extensions.as_ref();
        device.set_automation_supported(extensions.is_some());
        if let Some(extensions) = extensions
            && (self.published_revision != Some(extensions.automation_revision)
                || self.published != extensions.automation)
        {
            let dirty = self.rules != self.published;
            self.published.clone_from(&extensions.automation);
            self.published_revision = Some(extensions.automation_revision);
            if !dirty {
                self.reset();
            }
            self.render(&device);
        }
        let mut options = snapshot
            .performance_modes
            .iter()
            .map(|&mode| ControlAction::Performance { mode })
            .collect::<Vec<_>>();
        if snapshot
            .advanced
            .custom_power
            .as_ref()
            .is_some_and(|power| !power.limits.is_empty())
        {
            options.push(ControlAction::Device {
                command: AdvancedAction::ActivateCustomMode,
            });
        }
        if let Some(display) = &snapshot.advanced.display {
            options.extend(display.rates_hz.iter().map(|&hz| ControlAction::Device {
                command: AdvancedAction::RefreshRate { hz },
            }));
        }
        if let Some(screen) = &snapshot.advanced.screen_brightness {
            options.extend(
                brightness_choices(&screen.levels)
                    .into_iter()
                    .map(|percent| ControlAction::Device {
                        command: AdvancedAction::ScreenBrightness { percent },
                    }),
            );
        }
        if snapshot.battery_conservation.is_some() {
            options.extend([true, false].map(|enabled| ControlAction::Conservation { enabled }));
        }

        let keyboard_max = match snapshot.advanced.keyboard {
            Some(legion_common::KeyboardKind::White) => snapshot.advanced.white_keyboard_max_level,
            Some(legion_common::KeyboardKind::FourZone) => {
                snapshot.advanced.keyboard_brightness.map(|_| 2)
            }
            Some(legion_common::KeyboardKind::Spectrum) => {
                snapshot.advanced.keyboard_brightness.map(|_| 9)
            }
            None => None,
        };
        if let Some(max_level) = keyboard_max {
            options.extend((0..=max_level).map(|level| ControlAction::Device {
                command: AdvancedAction::KeyboardBrightness { level },
            }));
        }
        if self.options != options {
            self.options = options;
            device.set_action_options(model(self.options.iter().map(action_label)));
        }
    }

    pub fn accept(&mut self, window: &AppWindow, extensions: &Extensions) {
        self.published.clone_from(&extensions.automation);
        self.published_revision = Some(extensions.automation_revision);
        self.reset();
        self.render(&window.global::<Device>());
    }

    pub fn command(&self) -> Result<(u32, Vec<AutomationRule>), &'static str> {
        if self.rules.iter().any(|rule| rule.actions.is_empty()) {
            return Err("请为每条规则添加至少一个动作。");
        }
        Ok((self.revision, self.rules.clone()))
    }

    pub fn export(&self) -> Result<String, String> {
        let (_, rules) = self.command().map_err(str::to_owned)?;
        toml::to_string_pretty(&AutomationConfig { rules }).map_err(|error| error.to_string())
    }

    fn reset(&mut self) {
        self.rules.clone_from(&self.published);
        self.revision = self.published_revision.unwrap_or_default();
        self.selected = match self.rules.len() {
            0 => None,
            size => Some(self.selected.unwrap_or(0).min(size - 1)),
        };
    }

    fn render(&self, device: &Device<'_>) {
        device.set_automation_dirty(self.rules != self.published);
        device.set_rule_index(self.selected.map_or(-1, |index| index as i32));
        device.set_rules(model(self.rules.iter().map(|rule| {
            let (_, name) = TRIGGERS[trigger_index(rule.trigger)];
            RuleRow {
                label: name.into(),
                enabled: rule.enabled,
            }
        })));
        if let Some(rule) = self.selected.and_then(|index| self.rules.get(index)) {
            device.set_rule_fields(RuleFields {
                trigger: trigger_index(rule.trigger) as i32,
                executable: rule.executable.as_deref().unwrap_or("").into(),
                celsius: rule.gpu_celsius_at_least.unwrap_or(80),
                cooldown: rule.cooldown_seconds as i32,
            });
            device.set_rule_actions(model(rule.actions.iter().map(action_label)));
        }
    }

    fn selected_mut(&mut self) -> Option<&mut AutomationRule> {
        self.rules.get_mut(self.selected?)
    }
}

pub fn bind(window: &AppWindow, state: &Rc<RefCell<ViewState>>) {
    let device = window.global::<Device>();
    let edit = mutator(window, state);
    device.on_select_rule(move |index| {
        edit(&mut |editor| {
            editor.selected =
                (index >= 0 && (index as usize) < editor.rules.len()).then_some(index as usize);
        })
    });
    let edit = mutator(window, state);
    device.on_new_rule(move || {
        edit(&mut |editor| {
            if editor.rules.len() < 32 {
                editor.selected = Some(editor.rules.len());
                editor.rules.push(AutomationRule {
                    enabled: true,
                    trigger: Trigger::OnAc,
                    executable: None,
                    gpu_celsius_at_least: None,
                    cooldown_seconds: 10,
                    actions: Vec::new(),
                });
            }
        })
    });
    let edit = mutator(window, state);
    device.on_toggle_rule(move |index| {
        edit(&mut |editor| {
            if let Some(rule) = editor.rules.get_mut(index as usize) {
                rule.enabled = !rule.enabled;
            }
        })
    });
    let edit = mutator(window, state);
    device.on_move_rule(move |index, delta| {
        edit(&mut |editor| {
            if let Some((from, to)) = reorder(&mut editor.rules, index, delta) {
                editor.selected = editor.selected.map(|selected| {
                    if selected == from {
                        to
                    } else if selected == to {
                        from
                    } else {
                        selected
                    }
                });
            }
        })
    });
    let edit = mutator(window, state);
    device.on_delete_rule(move |index| {
        edit(&mut |editor| {
            let index = index as usize;
            if index < editor.rules.len() {
                editor.rules.remove(index);
                editor.selected =
                    (!editor.rules.is_empty()).then(|| index.min(editor.rules.len() - 1));
            }
        })
    });
    let edit = mutator(window, state);
    let view = window.as_weak();
    device.on_update_trigger(move |index, executable, celsius, cooldown| {
        let Some(&(trigger, _)) = TRIGGERS.get(index as usize) else {
            return;
        };
        let process = matches!(trigger, Trigger::GameStarted | Trigger::GameStopped);
        let name = executable.trim();
        if process
            && (name.len() > 128
                || !name.to_ascii_lowercase().ends_with(".exe")
                || name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control))
        {
            if let Some(window) = view.upgrade() {
                window
                    .global::<Device>()
                    .set_error("请输入进程的 .exe 文件名，无需填写路径。".into());
            }
            return;
        }
        edit(&mut |editor| {
            if let Some(rule) = editor.selected_mut() {
                rule.trigger = trigger;
                rule.executable = process.then(|| name.to_owned());
                rule.gpu_celsius_at_least =
                    (trigger == Trigger::Temperature).then_some(celsius.clamp(30, 110));
                rule.cooldown_seconds = cooldown.clamp(1, 3600) as u64;
            }
        });
    });
    let edit = mutator(window, state);
    device.on_add_rule_action(move |index| {
        edit(&mut |editor| {
            if let Some(action) = editor.options.get(index as usize).cloned()
                && let Some(rule) = editor.selected_mut()
                && rule.actions.len() < 8
            {
                rule.actions.push(action);
            }
        })
    });
    let edit = mutator(window, state);
    device.on_move_rule_action(move |index, delta| {
        edit(&mut |editor| {
            if let Some(rule) = editor.selected_mut() {
                reorder(&mut rule.actions, index, delta);
            }
        })
    });
    let edit = mutator(window, state);
    device.on_delete_rule_action(move |index| {
        edit(&mut |editor| {
            if let Some(rule) = editor.selected_mut()
                && (index as usize) < rule.actions.len()
            {
                rule.actions.remove(index as usize);
            }
        })
    });
    let edit = mutator(window, state);
    device.on_discard_automation(move || edit(&mut Editor::reset));
}

fn mutator(
    window: &AppWindow,
    state: &Rc<RefCell<ViewState>>,
) -> impl Fn(&mut dyn FnMut(&mut Editor)) + 'static {
    let view = window.as_weak();
    let state = state.clone();
    move |change| {
        if let Some(window) = view.upgrade() {
            let device = window.global::<Device>();
            let mut state = state.borrow_mut();
            change(&mut state.editor);
            state.editor.render(&device);
            device.set_error("".into());
        }
    }
}

fn reorder<T>(values: &mut [T], index: i32, delta: i32) -> Option<(usize, usize)> {
    let (from, to) = (
        usize::try_from(index).ok()?,
        usize::try_from(index.checked_add(delta)?).ok()?,
    );
    if from < values.len() && to < values.len() {
        values.swap(from, to);
        Some((from, to))
    } else {
        None
    }
}

fn trigger_index(trigger: Trigger) -> usize {
    TRIGGERS
        .iter()
        .position(|&(value, _)| trigger == value)
        .expect("all triggers listed")
}

fn action_label(action: &ControlAction) -> SharedString {
    match action {
        ControlAction::Performance { mode } => match mode {
            PerformanceMode::Quiet => "切换到安静模式".into(),
            PerformanceMode::Balanced => "切换到均衡模式".into(),
            PerformanceMode::Performance => "切换到野兽模式".into(),
        },
        ControlAction::Conservation { enabled: true } => "开启电池养护".into(),
        ControlAction::Conservation { enabled: false } => "关闭电池养护".into(),
        ControlAction::Device { command } => match command {
            AdvancedAction::ActivateCustomMode => "启用自定义模式".into(),
            AdvancedAction::RefreshRate { hz } => format!("主屏刷新率 {hz} Hz").into(),
            AdvancedAction::ScreenBrightness { percent } => format!("内屏亮度 {percent}%").into(),
            AdvancedAction::GraphicsMode {
                mode: GraphicsMode::Hybrid,
            } => "切换到混合显卡".into(),
            AdvancedAction::GraphicsMode {
                mode: GraphicsMode::Discrete,
            } => "切换到独显直连".into(),
            AdvancedAction::GraphicsMode {
                mode: GraphicsMode::HybridIGpuOnly,
            } => "切换到仅核显".into(),
            AdvancedAction::GraphicsMode {
                mode: GraphicsMode::HybridAuto,
            } => "切换到自动混合".into(),
            AdvancedAction::Hdr { enabled: true } => "开启 HDR".into(),
            AdvancedAction::Hdr { enabled: false } => "关闭 HDR".into(),
            AdvancedAction::Overdrive { enabled: true } => "开启 OD".into(),
            AdvancedAction::Overdrive { enabled: false } => "关闭 OD".into(),
            AdvancedAction::FnLock { .. } => "Fn 锁（仅手动）".into(),
            AdvancedAction::WinKeyLock { .. } => "Win 键锁（仅手动）".into(),
            AdvancedAction::TouchpadLock { .. } => "触控板锁（仅手动）".into(),
            AdvancedAction::RestartDiscreteGpu => "重启独显驱动（仅手动）".into(),
            AdvancedAction::PowerLimit { limit, watts } => {
                format!("{} {watts} {}", limit.label(), limit.unit()).into()
            }
            AdvancedAction::FanFullSpeed { enabled: true } => "开启风扇全速".into(),
            AdvancedAction::FanFullSpeed { enabled: false } => "关闭风扇全速".into(),
            AdvancedAction::FanTable { .. } => "应用风扇曲线".into(),
            AdvancedAction::ResetFanTable => "恢复默认风扇曲线".into(),
            AdvancedAction::SetCpuOverclock { enabled: true } => "开启 CPU 超频".into(),
            AdvancedAction::SetCpuOverclock { enabled: false } => "关闭 CPU 超频".into(),
            AdvancedAction::SetCpuOcParam { tune_id, value } => {
                format!("CPU 超频参数 {tune_id:#X} = {value}").into()
            }
            AdvancedAction::ApplyCpuOcDefaults => "应用 CPU 官方默认".into(),
            AdvancedAction::ResetCpuOverclock => "恢复 CPU 出厂默认".into(),
            AdvancedAction::SetGpuOverclock { enabled: true } => "开启 GPU 超频".into(),
            AdvancedAction::SetGpuOverclock { enabled: false } => "关闭 GPU 超频".into(),
            AdvancedAction::SetGpuOcOffsets { core_mhz, mem_mhz } => {
                format!("应用 GPU 偏移 {core_mhz:+} / {mem_mhz:+} MHz").into()
            }
            AdvancedAction::ApplyGpuOcDefaults => "应用 GPU 官方默认".into(),
            AdvancedAction::ResetGpuOverclock => "归零 GPU 超频".into(),
            AdvancedAction::KeyboardColor { color } => format!(
                "键盘颜色 #{:02X}{:02X}{:02X}",
                color.red, color.green, color.blue
            )
            .into(),
            AdvancedAction::KeyboardZones { .. } => "设置四区键盘颜色".into(),
            AdvancedAction::KeyboardBrightness { level } => format!("键盘亮度 {level}").into(),
            AdvancedAction::AlwaysOnUsb { mode } => {
                use legion_common::AlwaysOnUsbMode::*;
                match mode {
                    Off => "关闭 USB 待机供电",
                    OnWhenSleeping => "仅睡眠时 USB 供电",
                    OnAlways => "睡眠及关机时 USB 供电",
                }
                .into()
            }
            AdvancedAction::BatteryNightCharge { enabled: true } => "开启夜间充电".into(),
            AdvancedAction::BatteryNightCharge { enabled: false } => "关闭夜间充电".into(),
            AdvancedAction::LogoLight { enabled: true } => "开启 A 面 Logo 灯".into(),
            AdvancedAction::LogoLight { enabled: false } => "关闭 A 面 Logo 灯".into(),
            AdvancedAction::FlipToStart { enabled: true } => "开启翻盖开机".into(),
            AdvancedAction::FlipToStart { enabled: false } => "关闭翻盖开机".into(),
            AdvancedAction::InstantBoot { mode } => {
                use legion_common::InstantBootMode::*;
                match mode {
                    Off => "关闭通电自启",
                    AcAdapter => "仅电源适配器通电自启",
                    UsbPowerDelivery => "仅 USB-PD 通电自启",
                    AcAdapterAndUsbPowerDelivery => "电源适配器与 USB-PD 通电自启",
                }
                .into()
            }
            AdvancedAction::RapidCharge { enabled } => if *enabled {
                "开启快速充电"
            } else {
                "关闭快速充电"
            }
            .into(),
        },
    }
}
