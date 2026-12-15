use std::{cell::RefCell, rc::Rc};

use legion_app::config;
use legion_common::{PowerPreset, PowerSetting, Snapshot};
use slint::ComponentHandle;

use crate::{
    AppWindow, Device,
    bindings::{ViewState, model},
};

pub fn target(state: &Snapshot) -> Option<String> {
    if state.advanced.custom_power.as_ref()?.limits.is_empty() {
        return None;
    }
    if state.mock {
        return Some("mock".into());
    }
    let machine = state.machine.as_ref()?;
    Some(format!(
        "{}:{}",
        machine.machine_type.as_deref()?,
        machine.bios_version.as_ref()?.raw
    ))
}

pub fn refresh(device: &Device<'_>, key: Option<&str>) {
    device.set_presets_supported(key.is_some());
    match key.map(|key| config::power_presets().map(|all| (key, all))) {
        Some(Ok((key, all))) => show(device, key, all),
        Some(Err(error)) => {
            device.set_power_presets(model([]));
            device.set_error(format!("无法读取功耗预设（{error}）").into());
        }
        None => device.set_power_presets(model([])),
    }
}

pub fn bind(window: &AppWindow, state: &Rc<RefCell<ViewState>>) {
    let device = window.global::<Device>();
    let view = window.as_weak();
    let data = state.clone();
    device.on_save_preset(move |input| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        let data = data.borrow();
        let Some(snapshot) = data.latest.as_ref() else {
            return;
        };
        let Some(key) = target(snapshot) else { return };
        let name = input.trim();
        if name.is_empty() || name.chars().count() > 32 || name.chars().any(char::is_control) {
            device.set_error("请输入 1 到 32 个字符作为预设名称。".into());
            return;
        }
        let Some(power) = &snapshot.advanced.custom_power else {
            return;
        };
        let limits = power
            .limits
            .iter()
            .map(|limit| PowerSetting {
                limit: limit.limit,
                watts: limit.watts,
            })
            .collect();
        let result = config::edit_power_presets(|all| {
            if let Some(existing) = all
                .iter_mut()
                .find(|preset| preset.device == key && preset.name == name)
            {
                existing.limits = limits;
            } else {
                all.push(PowerPreset {
                    device: key.clone(),
                    name: name.into(),
                    limits,
                });
            }
        });
        match result {
            Ok(all) => {
                show(&device, &key, all);
                device.set_error("".into());
                device.set_notice(format!("已保存预设「{name}」。").into());
            }
            Err(error) => device.set_error(format!("无法保存预设（{error}）").into()),
        }
    });
    let view = window.as_weak();
    let data = state.clone();
    device.on_delete_preset(move |name| {
        let Some(window) = view.upgrade() else { return };
        let device = window.global::<Device>();
        let Some(key) = data.borrow().latest.as_ref().and_then(target) else {
            return;
        };
        match config::edit_power_presets(|all| {
            all.retain(|preset| preset.device != key || preset.name.as_str() != name.as_str());
        }) {
            Ok(all) => {
                show(&device, &key, all);
                device.set_error("".into());
                device.set_notice(format!("已删除预设「{name}」。").into());
            }
            Err(error) => device.set_error(format!("无法删除预设（{error}）").into()),
        }
    });
}

pub fn find(state: &ViewState, name: &str) -> Result<Vec<PowerSetting>, String> {
    let key = state
        .latest
        .as_ref()
        .and_then(target)
        .ok_or("当前设备无法应用预设。")?;
    let all = config::power_presets().map_err(|error| format!("无法读取功耗预设（{error}）"))?;
    all.into_iter()
        .find(|preset| preset.device == key && preset.name == name)
        .map(|preset| preset.limits)
        .ok_or_else(|| "当前设备找不到所选预设。".into())
}

fn show(device: &Device<'_>, key: &str, all: Vec<PowerPreset>) {
    device.set_power_presets(model(
        all.into_iter()
            .filter(|preset| preset.device == key)
            .map(|preset| preset.name.into()),
    ));
}
