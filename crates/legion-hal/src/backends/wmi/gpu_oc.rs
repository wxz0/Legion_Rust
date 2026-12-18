use super::*;
use crate::backends::power::power_status;
use legion_common::{GpuOcBoundsSource, GpuOverclockState};

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "Active")]
    active: bool,
    #[serde(rename = "ClockID")]
    clock: u32,
    #[serde(rename = "PStateID", default)]
    pstate: u32,
    #[serde(rename = "OCMinOffset")]
    min: u32,
    #[serde(rename = "OCMaxOffset")]
    max: u32,
    #[serde(rename = "OCOffsetFreq")]
    preset: u32,
    #[serde(rename = "OCOffsetScale", default)]
    scale: u32,
    #[serde(rename = "Interval", default)]
    interval: u32,
}

fn optional_gate(result: Result<u32, HalError>) -> Result<bool, HalError> {
    match result {
        Ok(value) => Ok(value != 0),
        Err(HalError::Unsupported) => Ok(true),
        Err(error) => Err(error),
    }
}

const GAMEZONE_GPU_OC: &str = "LENOVO_GAMEZONE_GPU_OC_DATA";

fn active_rows(name: &str, mut rows: Vec<Row>) -> Result<Vec<Row>, HalError> {
    rows.retain(|row| row.active && row.pstate == 0);
    // The 82WM GameZone table numbers core/memory 0/1. Normalize only
    // that complete pair to the 0/4 domains used by the bounds checks.
    if name == GAMEZONE_GPU_OC && rows.iter().any(|row| row.clock == 1) {
        if rows.len() != 2 || !rows.iter().any(|row| row.clock == 0) {
            return Err(HalError::Unsupported);
        }
        for row in &mut rows {
            if row.clock == 1 {
                row.clock = 4;
            }
        }
    }
    Ok(rows)
}

fn firmware_rows(wmi: &WMIConnection) -> Result<Vec<Row>, HalError> {
    for name in ["LENOVO_GPU_OVERCLOCKING_DATA", GAMEZONE_GPU_OC] {
        match wmi.raw_query::<Row>(&format!("SELECT * FROM {name}")) {
            Ok(rows) => {
                let rows = active_rows(name, rows)?;
                if !rows.is_empty() {
                    return Ok(rows);
                }
            }
            // WBEM_E_NOT_SUPPORTED, missing class or no instances.
            Err(WMIError::HResultError { hres }) if hres as u32 == 0x8004_100c => (),
            Err(error) => match wmi_error(error) {
                HalError::Unsupported => (),
                error => return Err(error),
            },
        }
    }
    Ok(Vec::new())
}

fn bounds(
    rows: &[Row],
    clock: u32,
    fallback: (i32, i32, i32, i32),
) -> Result<(i32, i32, i32, i32), HalError> {
    let (mut low, mut high, mut step, mut preset) = fallback;
    let mut seen = false;
    for row in rows.iter().filter(|row| row.clock == clock) {
        if seen {
            return Err(HalError::Unsupported);
        }
        seen = true;
        let scale = i32::try_from(row.scale.max(1)).map_err(|_| HalError::Unsupported)?;
        let decode = |v: u32| -> Result<i32, HalError> {
            let v = v as i32; // signed offsets transported in a CIM UInt32
            if v % scale != 0 {
                return Err(HalError::Unsupported);
            }
            Ok(v / scale)
        };
        let min = decode(row.min)?;
        let max = decode(row.max)?;
        if min > 0 || max < 0 || min >= max {
            return Err(HalError::Unsupported);
        }
        low = low.max(min);
        high = high.min(max);
        // Some BIOSes describe Interval as a delay. Never loosen the base grid.
        // Intersect with a nonzero interval when it also describes a valid MHz grid.
        let interval = decode(row.interval)?;
        if interval < 0 || (interval > 0 && min % interval != 0) {
            return Err(HalError::Unsupported);
        }
        if interval > 0 {
            step = (step..=1000)
                .find(|n| n % step == 0 && n % interval == 0)
                .ok_or(HalError::Unsupported)?;
        }
        preset = decode(row.preset)?;
    }
    if !rows.is_empty() && !seen {
        return Err(HalError::Unsupported);
    }
    low = low / step * step;
    high = high / step * step;
    if low == high {
        return Err(HalError::Unsupported);
    }
    Ok((low, high, step, preset.clamp(low, high) / step * step))
}

fn settings(rows: &[Row], mode: u32, ac_fit: bool) -> Result<GpuOverclockState, HalError> {
    let (cl, ch, cs, cd) = bounds(rows, 0, (-200, 200, 5, 100))?;
    let (ml, mh, ms, md) = bounds(rows, 4, (-500, 400, 10, 200))?;
    Ok(GpuOverclockState {
        supported: true,
        mode_allowed: matches!(mode, 2 | 3 | 0xe0 | 255),
        ac_fit,
        source: if rows.is_empty() {
            GpuOcBoundsSource::NvApiClamped
        } else {
            GpuOcBoundsSource::FirmwareTable
        },
        core_min_mhz: cl,
        core_max_mhz: ch,
        core_step_mhz: cs as u32,
        core_default_oc_mhz: cd,
        mem_min_mhz: ml,
        mem_max_mhz: mh,
        mem_step_mhz: ms as u32,
        mem_default_oc_mhz: md,
        ..Default::default()
    })
}

fn gpu_feature_id(version: u32, mode: u32) -> Option<u32> {
    // Legion Zone v3 has no GPU switch mapping for Extreme (0xe0).
    (version >= 3 && matches!(mode, 1 | 2 | 3 | 255)).then_some(0x0205_0000 | (mode << 8))
}

fn firmware_switch(wmi: &WMIConnection, mode: u32) -> Option<(u32, Option<u32>)> {
    let other = path::<OtherMethod>(wmi, OTHER_METHOD).ok()?;
    let read = |id| read_capability(wmi, &other, id).ok();
    let id = gpu_feature_id(read(0x0009_0000)?, mode)?;
    Some((id, read(id)))
}

impl WmiHandle {
    pub(crate) async fn gpu_oc_settings(&self) -> Result<GpuOverclockState, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = path::<GameZone>(wmi, GAME_ZONE)?;
            let read = |method| read_game_zone(wmi, &path, method);
            if !optional_gate(read("IsSupportGpuOC"))? {
                return Err(HalError::Unsupported);
            }
            let ac = power_status().is_ok_and(|s| s.ACLineStatus == 1)
                && optional_gate(read("IsACFitForOC"))?;
            let mode = read("GetSmartFanMode")?;
            let mut state = settings(&firmware_rows(wmi)?, mode, ac)?;
            if let Some((id, value)) = firmware_switch(wmi, mode) {
                state.firmware_feature_id = Some(id);
                state.firmware_value = value;
            }
            Ok(state)
        })
        .await
    }

    pub async fn gpu_oc_restore_requested(&self) -> Result<bool, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = path::<GameZone>(wmi, GAME_ZONE)?;
            restore_requested(wmi, &path)
        })
        .await
    }
}

pub(super) fn restore_requested(wmi: &WMIConnection, path: &str) -> Result<bool, HalError> {
    // idx is the "clean flag" input. Only read, never acknowledge it here.
    let result = call_method(
        wmi,
        path,
        GAME_ZONE,
        "IsRestoreOCValue",
        [("idx", Variant::UI4(0))],
    )?
    .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&result), "IsRestoreOCValue")?;
    Ok(read_number(&result, "Data")? != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_switch_uses_the_current_v3_mode_only() {
        for mode in [1, 2, 3, 255] {
            assert_eq!(gpu_feature_id(3, mode), Some(0x0205_0000 + mode * 256));
            assert_eq!(gpu_feature_id(2, mode), None);
        }
        assert_eq!(gpu_feature_id(3, 0xe0), None);
        assert_eq!(gpu_feature_id(3, 0), None);
    }
    #[test]
    fn legacy_gates_never_override_denial_or_battery() {
        assert!(optional_gate(Err(HalError::Unsupported)).unwrap());
        assert!(!optional_gate(Ok(0)).unwrap());
        assert!(optional_gate(Err(HalError::AccessDenied)).is_err());
        let state = settings(&[], 2, false).unwrap();
        assert!(!state.ac_fit && state.mode_allowed);
        assert!(!settings(&[], 1, true).unwrap().mode_allowed);
        for mode in [2, 3, 0xe0, 255] {
            assert!(settings(&[], mode, true).unwrap().mode_allowed);
        }
    }
    #[test]
    fn gamezone_82wm_recognizes_memory_clock_one_only_in_a_complete_pair() {
        let row = |clock, max, preset| Row {
            active: true,
            clock,
            pstate: 0,
            min: 0,
            max,
            preset,
            scale: 1,
            interval: 0,
        };
        let core = || row(0, 200, 150);
        let mem = || row(1, 400, 200);
        let rows = active_rows(GAMEZONE_GPU_OC, vec![mem(), core()]).unwrap();
        let state = settings(&rows, 2, true).unwrap();
        assert!(state.supported && state.mode_allowed && state.ac_fit);
        assert_eq!(state.source, GpuOcBoundsSource::FirmwareTable);
        assert_eq!(
            (
                state.core_min_mhz,
                state.core_max_mhz,
                state.core_default_oc_mhz
            ),
            (0, 200, 150)
        );
        assert_eq!(
            (
                state.mem_min_mhz,
                state.mem_max_mhz,
                state.mem_default_oc_mhz
            ),
            (0, 400, 200)
        );
        assert!(active_rows(GAMEZONE_GPU_OC, vec![mem()]).is_err());
        assert!(active_rows(GAMEZONE_GPU_OC, vec![core(), mem(), row(4, 400, 200)]).is_err());
        let rows = active_rows("LENOVO_GPU_OVERCLOCKING_DATA", vec![core(), mem()]).unwrap();
        assert!(settings(&rows, 2, true).is_err());
    }

    #[test]
    fn firmware_caps_and_steps_intersect_the_safe_grid() {
        let row = |clock| Row {
            clock,
            active: true,
            pstate: 0,
            min: (-120i32) as u32,
            max: 800,
            preset: 250,
            scale: 1,
            interval: 20,
        };
        let state = settings(&[row(4), row(0)], 3, true).unwrap();
        assert_eq!(
            (
                state.core_min_mhz,
                state.core_max_mhz,
                state.core_step_mhz,
                state.core_default_oc_mhz
            ),
            (-120, 200, 20, 200)
        );
        assert_eq!(state.mem_max_mhz, 400);
        assert!(settings(&[row(0)], 3, true).is_err());
    }
}
