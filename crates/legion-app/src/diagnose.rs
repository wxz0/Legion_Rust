use legion_common::{DriverStatus, Snapshot};
use serde_json::{Value, json};

pub fn report(snapshot: &Snapshot) -> Value {
    let machine = snapshot.machine.as_ref();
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
    json!({
        "schema_version": 1,
        "cli_version": env!("CARGO_PKG_VERSION"),
        "mock": snapshot.mock,
        "machine": machine,
        "capabilities": {
            "performance_modes": snapshot.performance_modes,
            "battery_conservation": snapshot.battery_conservation.is_some(),
            "rapid_charge": snapshot.advanced.rapid_charge.is_some(),
            "display": snapshot.advanced.display,
            "graphics_mode": snapshot.advanced.graphics,
            "custom_power": snapshot.advanced.custom_power,
            "keyboard": snapshot.advanced.keyboard,
        },
        "state": {
            "performance_mode": snapshot.performance_mode,
            "battery_conservation": snapshot.battery_conservation,
            "rapid_charge": snapshot.advanced.rapid_charge,
            "conflicting_services": snapshot.conflicts,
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
