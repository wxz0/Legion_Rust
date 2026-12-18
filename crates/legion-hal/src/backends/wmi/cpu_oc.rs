use super::tuning::{CPU_METHOD, confirm, instance, invoke};
use super::*;
use crate::{
    backends::{interactive_user, power::power_status},
    cpu_oc::{self, Write},
};
use legion_common::{
    AdvancedAction, CpuOcFirmware, CpuOcFirmwareRow, CpuOcParam, CpuOverclockState,
};
use windows::{Win32::System::Variant::VARIANT, core::w};

const TABLE: &str = "LENOVO_CPU_OVERCLOCKING_DATA";
const SET: &str = "CPU_Set_OC_Data";
const ENABLE: u32 = 0x0108_0000;

// The 82WM provider explicitly describes Interval as "Delay time in ms.".
// Do not infer a slider grid from the magnitude of this field.
fn interval_description(wmi: &WMIConnection) -> Option<String> {
    let class = wmi.get_object(TABLE).ok()?;
    let mut value = VARIANT::default();
    // SAFETY: the class and output VARIANT live through both synchronous COM calls.
    unsafe {
        let qualifiers = class.inner.GetPropertyQualifierSet(w!("Interval")).ok()?;
        qualifiers
            .Get(w!("Description"), 0, &mut value, std::ptr::null_mut())
            .ok()?;
    }
    match Variant::from_variant(&value).ok()? {
        Variant::String(s) => Some(s),
        _ => None,
    }
}

fn param(row: &CpuOcFirmwareRow) -> Option<CpuOcParam> {
    let scale = row.scale_value;
    // Only losslessly representable unsigned fixed-point grids are editable.
    // In particular a float bit pattern for 1.0 must never become a multiplier.
    if scale == 0 || scale > (1 << 24) || row.interval == 0 {
        return None;
    }
    let decode = |n: u32| n.is_multiple_of(scale).then_some(n / scale);
    let (name, unit) = row.label();
    let default_value = decode(row.default_value)?;
    let mut p = CpuOcParam {
        mode: row.mode,
        tune_id: row.tune_id,
        name,
        unit: unit.into(),
        negative_display: row.tune_id == 0x414d4403,
        min: decode(row.min_value)?,
        max: decode(row.max_value)?,
        step: decode(row.interval)?,
        default_value,
        oc_default: default_value,
        value: default_value,
        scale,
        oc_order: row.oc_order,
        noc_order: row.noc_order,
    };
    // Slint sliders use single precision. Reject ambiguous or lossy endpoints.
    if p.max > (1 << 24)
        || p.min >= p.max
        || cpu_oc::encode(&p, p.max).is_err()
        || cpu_oc::encode(&p, default_value).is_err()
    {
        return None;
    }
    if let Some(oc) = decode(row.oc_value).filter(|&n| cpu_oc::encode(&p, n).is_ok()) {
        p.oc_default = oc;
    }
    Some(p)
}

fn parameters(fw: &CpuOcFirmware) -> Option<Vec<CpuOcParam>> {
    let description = fw
        .interval_description
        .as_deref()?
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if !matches!(
        description.as_str(),
        "step" | "step size" | "value step" | "step value"
    ) {
        return None;
    }
    let mut ids = std::collections::BTreeSet::new();
    fw.rows
        .iter()
        .map(|r| {
            if !ids.insert(r.tune_id) {
                return None;
            }
            param(r)
        })
        .collect()
}

fn settings(
    fw: CpuOcFirmware,
    ac_fit: bool,
    previous: Option<&CpuOverclockState>,
) -> CpuOverclockState {
    let supported = fw.has_setter && !fw.rows.is_empty();
    let params = parameters(&fw);
    let warning = if !supported {
        Some("缺少 CPU 超频参数表或写入接口。")
    } else if !fw.support_confirmed() {
        Some(match (fw.bios_support, fw.cpu_support) {
            (Some(0), Some(0)) => "BIOS 和 CPU 超频支持标志均为 0，固件未开放写入。",
            (Some(0), _) => "BIOS 超频支持标志为 0，固件未开放写入。",
            (_, Some(0)) => "CPU 超频支持标志为 0，固件未开放写入。",
            _ => "无法确认 BIOS 或 CPU 的超频支持状态，已禁用写入。",
        })
    } else if params.is_none() {
        Some("固件数值编码或步长未确认，已禁用写入。")
    } else if fw.bios_mode.is_none() {
        Some("无法读取 BIOS 超频状态。")
    } else if fw.bios_mode != Some(3) {
        Some("BIOS 尚未开启 CPU 超频。")
    } else if !matches!(fw.feature_value, Some(0 | 1)) {
        Some("无法确认 CPU 超频开关状态。")
    } else if fw.restore_requested.is_none() {
        Some("无法确认固件恢复标志，已暂停写入。")
    } else if fw.restore_requested == Some(true) {
        Some("固件请求恢复超频设置，已暂停写入。")
    } else {
        None
    };
    let mut state = CpuOverclockState {
        supported,
        bios_oc_enabled: fw.bios_mode == Some(3),
        mode_allowed: matches!(fw.smart_fan_mode, Some(3 | 0xe0 | 255)),
        ac_fit,
        enabled: fw.feature_value == Some(1),
        params: params.unwrap_or_default(),
        warning: warning.map(String::from),
        reboot_required: previous.is_some_and(|s| s.reboot_required),
        firmware: Some(fw),
    };
    // OCValue is a preset, not a live readback. Preserve only the values
    // acknowledged in this session while the corresponding rows are unchanged.
    if let Some(old) = previous
        && old.enabled == state.enabled
        && old.reboot_required
        && old.firmware.as_ref().map(|f| &f.rows) == state.firmware.as_ref().map(|f| &f.rows)
    {
        for (new, prior) in state.params.iter_mut().zip(&old.params) {
            new.value = prior.value;
        }
    }
    state
}

fn read_gate(wmi: &WMIConnection, game: &str, name: &str) -> Result<u32, HalError> {
    let result = wmi
        .exec_method(game, name, None)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&result), name)?;
    read_number(&result, "Data")
}

fn adapter(wmi: &WMIConnection, game: &str) -> Result<Option<u32>, HalError> {
    // A failed call to a present method is not permission to use the fallback.
    match wmi
        .get_object(GAME_ZONE)
        .map_err(wmi_error)?
        .get_method_in_out("IsACFitForOC")
    {
        Err(WMIError::HResultError { hres }) if matches!(hres as u32, 0x80041002 | 0x8004102e) => {
            Ok(None)
        }
        Err(e) => Err(wmi_error(e)),
        Ok(_) => read_gate(wmi, game, "IsACFitForOC").map(Some),
    }
}

fn ac_allowed(adapter: &Result<Option<u32>, HalError>) -> bool {
    matches!(adapter, Ok(None | Some(1))) && power_status().is_ok_and(|s| s.ACLineStatus == 1)
}

fn inspect(
    wmi: &WMIConnection,
    previous: Option<&CpuOverclockState>,
) -> Result<CpuOverclockState, HalError> {
    let mut rows: Vec<CpuOcFirmwareRow> = wmi
        .raw_query(format!("SELECT * FROM {TABLE}"))
        .map_err(wmi_error)?;
    rows.retain(|row| row.active);
    if rows.is_empty() {
        return Err(HalError::Unsupported);
    }
    // A missing GameZone instance prevents writes but does not invalidate the table.
    let game = path::<GameZone>(wmi, GAME_ZONE);
    let read = |method| {
        read_gate(wmi, game.as_deref().ok()?, method)
            .inspect_err(|error| tracing::debug!(%error,method,"CPU OC gate unavailable"))
            .ok()
    };
    let ac = game
        .as_deref()
        .map_err(Clone::clone)
        .and_then(|path| adapter(wmi, path));
    let ac_fit = ac_allowed(&ac);
    let fw = CpuOcFirmware {
        rows,
        interval_description: interval_description(wmi),
        has_setter: wmi
            .get_object(CPU_METHOD)
            .and_then(|c| c.get_method(SET))
            .ok()
            .flatten()
            .is_some()
            && instance(wmi, CPU_METHOD).is_ok(),
        bios_support: read("IsBIOSSupportOC"),
        cpu_support: read("IsSupportCpuOC"),
        bios_mode: read("GetBIOSOCMode"),
        smart_fan_mode: read("GetSmartFanMode"),
        restore_requested: game
            .as_deref()
            .ok()
            .and_then(|path| gpu_oc::restore_requested(wmi, path).ok()),
        ac_fit: ac.ok().flatten(),
        feature_value: path::<OtherMethod>(wmi, OTHER_METHOD)
            .and_then(|p| read_capability(wmi, &p, ENABLE))
            .ok(),
    };
    Ok(settings(fw, ac_fit, previous))
}

fn execute(
    wmi: &WMIConnection,
    state: &mut CpuOverclockState,
    action: AdvancedAction,
) -> Result<(), HalError> {
    let game = path::<GameZone>(wmi, GAME_ZONE)?;
    let cpu = instance(wmi, CPU_METHOD)?;
    let other = path::<OtherMethod>(wmi, OTHER_METHOD)?;
    cpu_oc::apply(state, action, |write| {
        if !ac_allowed(&adapter(wmi, &game)) {
            return Err(HalError::RequiresAc);
        }
        if !matches!(read_gate(wmi, &game, "GetSmartFanMode")?, 3 | 0xe0 | 255)
            || read_gate(wmi, &game, "GetBIOSOCMode")? != 3
        {
            return Err(HalError::Unsupported);
        }
        match write {
            Write::Enable(enabled) => {
                let target = u32::from(enabled);
                invoke(
                    wmi,
                    &other,
                    OTHER_METHOD,
                    "SetFeatureValue",
                    &[("IDs", ENABLE), ("value", target)],
                )?;
                confirm(|| read_capability(wmi, &other, ENABLE), target)
            }
            Write::Param { mode, tune_id, raw } => {
                let output = call_method(
                    wmi,
                    &cpu,
                    CPU_METHOD,
                    SET,
                    [
                        ("mode", Variant::UI1(mode)),
                        ("TuneID", Variant::UI4(tune_id)),
                        ("value", Variant::UI4(raw)),
                    ],
                )?
                .ok_or(HalError::Unsupported)?;
                match output.get_property("ReturnValue").map_err(wmi_error)? {
                    Variant::Bool(true) | Variant::UI4(0) | Variant::I4(0) => Ok(()),
                    _ => Err(HalError::Backend(format!("{SET} failed"))),
                }
            }
        }
    })
}

impl WmiHandle {
    pub async fn cpu_oc_settings(
        &self,
        previous: Option<CpuOverclockState>,
    ) -> Result<CpuOverclockState, HalError> {
        self.run(move |context| {
            inspect(
                context.lenovo.as_ref().map_err(Clone::clone)?,
                previous.as_ref(),
            )
        })
        .await
    }

    pub async fn apply_cpu_oc(
        &self,
        state: &mut CpuOverclockState,
        action: AdvancedAction,
    ) -> Result<(), HalError> {
        if !interactive_user::agent_elevated() {
            return Err(HalError::AccessDenied);
        }
        let previous = state.clone();
        let (updated, result) = self
            .run(move |context| {
                let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
                let mut current = inspect(wmi, Some(&previous))?;
                if current.firmware.as_ref().map(|f| &f.rows)
                    != previous.firmware.as_ref().map(|f| &f.rows)
                    || current.enabled != previous.enabled
                {
                    return Ok((current, Err(HalError::Unsupported)));
                }
                if current.warning.is_some() || current.params.is_empty() {
                    return Ok((current, Err(HalError::Unsupported)));
                }
                let result = execute(wmi, &mut current, action);
                if let Some(fw) = current.firmware.as_mut() {
                    if result.is_ok() {
                        fw.feature_value = Some(u32::from(current.enabled));
                    } else {
                        // A setter can succeed before its readback or a later row fails.
                        fw.feature_value = path::<OtherMethod>(wmi, OTHER_METHOD)
                            .and_then(|p| read_capability(wmi, &p, ENABLE))
                            .ok();
                        if fw.feature_value == Some(u32::from(!previous.enabled)) {
                            current.enabled = !previous.enabled;
                            current.reboot_required = true;
                        }
                        if !matches!(fw.feature_value, Some(0 | 1)) {
                            current.warning = Some("无法确认 CPU 超频开关状态。".into());
                        }
                    }
                }
                Ok((current, result))
            })
            .await?;
        *state = updated;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lpcn65ww_preserves_float_bits_and_never_offers_a_delay_as_a_step() {
        let rows = [
            (0x414d4401, 1.0f32, 10.0f32, 7.0f32),
            (0x414d4402, 0.0, 200.0, 200.0),
            (0x414d4403, -5.0, 5.0, 0.0),
        ]
        .into_iter()
        .map(|(tune_id, min, max, default)| CpuOcFirmwareRow {
            active: true,
            mode: 0,
            cpu_type: 1,
            tune_id,
            min_value: min.to_bits(),
            max_value: max.to_bits(),
            default_value: default.to_bits(),
            oc_value: default.to_bits(),
            interval: 200,
            scale_value: 1.0f32.to_bits(),
            oc_order: 1,
            noc_order: 4,
        })
        .collect();
        let mut fw = CpuOcFirmware {
            rows,
            interval_description: Some("Delay time in ms.".into()),
            bios_support: Some(0),
            cpu_support: Some(0),
            has_setter: true,
            smart_fan_mode: Some(2),
            ac_fit: Some(1),
            restore_requested: Some(false),
            ..Default::default()
        };
        let mut state = settings(fw.clone(), true, None);
        assert!(state.supported && !state.mode_allowed && state.params.is_empty());
        assert!(state.warning.as_deref().unwrap().contains("均为 0"));
        assert!(
            cpu_oc::apply(&mut state, AdvancedAction::ResetCpuOverclock, |_| panic!()).is_err()
        );
        assert_eq!(state.firmware.unwrap().rows[2].min_value, 3231711232);
        fw.cpu_support = Some(1);
        fw.bios_support = Some(1);
        fw.smart_fan_mode = Some(3);
        fw.bios_mode = Some(3);
        fw.feature_value = Some(1);
        let mut state = settings(fw.clone(), true, None);
        assert!(state.supported && state.warning.is_some());
        assert!(
            cpu_oc::apply(&mut state, AdvancedAction::ResetCpuOverclock, |_| panic!()).is_err()
        );
        fw.interval_description = Some("Step".into());
        assert!(parameters(&fw).is_none());
    }

    #[test]
    fn fixed_point_grids_require_a_known_step_valid_defaults_and_unique_ids() {
        let mut fw = CpuOcFirmware {
            rows: vec![CpuOcFirmwareRow {
                active: true,
                mode: 3,
                tune_id: u32::MAX,
                scale_value: 10,
                min_value: 100,
                max_value: 200,
                default_value: 150,
                oc_value: 181,
                interval: 10,
                ..Default::default()
            }],
            bios_support: Some(1),
            cpu_support: Some(1),
            has_setter: true,
            bios_mode: Some(3),
            feature_value: Some(0),
            restore_requested: Some(false),
            ..Default::default()
        };
        assert!(parameters(&fw).is_none());
        fw.interval_description = Some("Step size".into());
        let p = parameters(&fw).unwrap().remove(0);
        assert_eq!(
            (p.mode, p.tune_id, p.min, p.max, p.step, p.oc_default),
            (3, u32::MAX, 10, 20, 1, 15)
        );
        for mode in [1, 2, 3, 0xe0, 255] {
            fw.smart_fan_mode = Some(mode);
            let s = settings(fw.clone(), true, None);
            assert!(s.supported && s.warning.is_none());
            assert_eq!(s.mode_allowed, matches!(mode, 3 | 0xe0 | 255));
        }
        for denied in [Some(0), None] {
            fw.cpu_support = denied;
            let mut s = settings(fw.clone(), true, None);
            assert!(s.supported && !s.params.is_empty() && s.warning.is_some());
            // The HAL must also deny this without relying on display text.
            s.warning = None;
            assert!(
                cpu_oc::apply(&mut s, AdvancedAction::ResetCpuOverclock, |_| panic!()).is_err()
            );
        }
        fw.cpu_support = Some(1);
        fw.has_setter = false;
        assert!(!settings(fw.clone(), true, None).supported);
        fw.has_setter = true;
        let mut empty = fw.clone();
        empty.rows.clear();
        assert!(!settings(empty, true, None).supported);
        fw.bios_mode = Some(0);
        let s = settings(fw.clone(), true, None);
        assert!(s.supported && !s.bios_oc_enabled && s.warning.is_some());
        fw.rows.push(fw.rows[0].clone());
        assert!(parameters(&fw).is_none());
        fw.rows.pop();
        fw.rows[0].default_value = 201;
        assert!(parameters(&fw).is_none());
        fw.rows[0].default_value = 150;
        fw.rows[0].interval = 0;
        assert!(parameters(&fw).is_none());
    }
}
