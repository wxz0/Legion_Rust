use legion_common::{DriverStatus, Snapshot};
use serde_json::{Value, json};

pub fn report(snapshot: &Snapshot) -> Value {
    let machine = snapshot.machine.as_ref();
    let amd_pbo_ranges: Vec<_> = snapshot
        .advanced
        .cpu_oc
        .as_ref()
        .and_then(|cpu| cpu.firmware.as_ref())
        .into_iter()
        .flat_map(|fw| &fw.rows)
        .filter_map(|row| {
            let [min, max, default, preset] = row.amd_pbo_values()?;
            let (name, unit) = row.label();
            Some(
                json!({"tune_id": row.tune_id, "mode": row.mode, "name": name, "unit": unit,
                "min": min, "max": max, "default": default, "preset": preset}),
            )
        })
        .collect();
    let mut findings = Vec::new();
    if let Some(machine) = machine {
        for (component, state) in [
            ("lenovo_wmi", machine.drivers.lenovo_wmi),
            ("energy_drv", machine.drivers.energy_drv),
        ] {
            if state != DriverStatus::Ready {
                findings.push(json!({ "component": component, "state": state }));
            }
        }
    }
    match &snapshot.conflicts {
        Some(names) if !names.is_empty() => findings.push(json!({
            "component": "lenovo_controllers", "state": "active",
        })),
        None => findings.push(json!({
            "component": "lenovo_controllers", "state": "could_not_check",
        })),
        _ => {}
    }
    if snapshot
        .advanced
        .custom_power_conflicts
        .as_ref()
        .is_some_and(|names| !names.is_empty())
    {
        findings.push(json!({ "component": "custom_power_controllers", "state": "active" }));
    }
    json!({
        "schema_version": 1,
        "cli_version": env!("CARGO_PKG_VERSION"),
        "mock": snapshot.mock,
        "machine": machine,
        "capabilities": {
            "performance_modes": snapshot.performance_modes,
            "battery_conservation": snapshot.battery_conservation.is_some(),
            "rapid_charge": snapshot.advanced.rapid_charge.is_some(),
            "battery_health": snapshot.advanced.battery_health.is_some(),
            "always_on_usb": snapshot.advanced.always_on_usb.is_some(),
            "battery_night_charge": snapshot.advanced.battery_night_charge.is_some(),
            "flip_to_start": snapshot.advanced.flip_to_start.is_some(),
            "instant_boot": snapshot.advanced.instant_boot.is_some(),
            "screen_brightness": snapshot.advanced.screen_brightness.is_some(),
            "display": snapshot.advanced.display,
            "graphics_mode": snapshot.advanced.graphics,
            "graphics_modes": snapshot.advanced.graphics_modes,
            "hdr": snapshot.advanced.hdr.is_some(),
            "overdrive": snapshot.advanced.overdrive.is_some(),
            "custom_power": snapshot.advanced.custom_power,
            "cpu_oc": snapshot.advanced.cpu_oc,
            "amd_pbo_ranges": amd_pbo_ranges,
            "gpu_oc": snapshot.advanced.gpu_oc,
            "fan_full_speed": snapshot.advanced.custom_power.as_ref().and_then(|power| power.fan_full_speed),
            "fan_table": snapshot.advanced.custom_power.as_ref().and_then(|power| power.fan_table),
            "keyboard": snapshot.advanced.keyboard,
            "logo_light": snapshot.advanced.logo_light.is_some(),
            "fn_lock": snapshot.advanced.fn_lock.is_some(),
            "win_key_lock": snapshot.advanced.win_key_lock.is_some(),
            "touchpad_lock": snapshot.advanced.touchpad_lock.is_some(),
        },
        "state": {
            "performance_mode": snapshot.performance_mode,
            "motherboard_celsius": snapshot.telemetry.motherboard_celsius,
            "battery_conservation": snapshot.battery_conservation,
            "rapid_charge": snapshot.advanced.rapid_charge,
            "battery_health": snapshot.advanced.battery_health,
            "always_on_usb": snapshot.advanced.always_on_usb,
            "battery_night_charge": snapshot.advanced.battery_night_charge,
            "flip_to_start": snapshot.advanced.flip_to_start,
            "instant_boot": snapshot.advanced.instant_boot,
            "logo_light": snapshot.advanced.logo_light,
            "fn_lock": snapshot.advanced.fn_lock,
            "win_key_lock": snapshot.advanced.win_key_lock,
            "touchpad_lock": snapshot.advanced.touchpad_lock,
            "touchpad_lock_backend": snapshot.advanced.touchpad_lock_backend,
            "panel": snapshot.advanced.panel,
            "hdr": snapshot.advanced.hdr,
            "overdrive": snapshot.advanced.overdrive,
            "graphics_requires_reboot": snapshot.advanced.graphics_requires_reboot,
            "discrete_gpu_state": snapshot.advanced.discrete_gpu.as_ref().map(|gpu| gpu.state),
            "conflicting_services": snapshot.conflicts,
            "host_settings": snapshot.extensions.as_ref().and_then(|extension| extension.host_settings.as_ref()),
            "custom_power_conflicting_services": snapshot.advanced.custom_power_conflicts,
        },
        "findings": findings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_telemetry_from_an_older_agent() {
        let reading: legion_common::Telemetry =
            serde_json::from_str(r#"{"cpu_percent":23,"gpu_celsius":45,"battery_percent":72}"#)
                .unwrap();
        assert_eq!(reading.cpu_percent, Some(23));
        assert_eq!(reading.gpu_celsius, Some(45));
        assert_eq!(reading.cpu_mhz, None);
        assert_eq!(reading.fan1_rpm, None);
    }

    #[test]
    fn excludes_plugin_identifiers_and_contains_report_version() {
        let state = Snapshot {
            mock: true,
            agent_version: None,
            performance_mode: None,
            performance_modes: Vec::new(),
            battery_conservation: None,
            machine: None,
            conflicts: None,
            telemetry: Default::default(),
            advanced: Default::default(),
            active_plugins: vec!["local-only-plugin".into()],
            extensions: None,
        };
        let result = report(&state);
        assert_eq!(result["schema_version"], 1);
        assert!(!result.to_string().contains("local-only-plugin"));
    }
}
