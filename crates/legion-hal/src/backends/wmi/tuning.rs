use legion_common::{
    ControllerVersion, CustomPower, FirmwareFan, HalError, LimitState, PowerLimit,
    validate_fan_table,
};
use serde::Deserialize;
use wmi::{Variant, WMIConnection};

use super::{
    GAME_ZONE, GameZone, OTHER_METHOD, OtherMethod, WmiHandle, path, read_capability,
    read_game_zone, wmi_error, write_game_zone,
};
use super::{call_method, read_number, verify_return_code};
use crate::backends::power::power_status;

const CUSTOM_MODE: u32 = 255;
const CUSTOM_MODE_BIT: u32 = 1 << 16;
const MODE_MASK_ID: u32 = 0x0007_0000;
pub(super) const CPU_METHOD: &str = "LENOVO_CPU_METHOD";
const GPU_METHOD: &str = "LENOVO_GPU_METHOD";
const CAPABILITY_ID_MASK: u32 = 0xFFFF_00FF;
const FAN_FULL_SPEED_ID: u32 = 0x0402_0000;
const FAN_METHOD: &str = "LENOVO_FAN_METHOD";
const LEGACY_LIMITS: [PowerLimit; 3] = [PowerLimit::CpuPl1, PowerLimit::CpuPl2, PowerLimit::GpuTgp];

impl WmiHandle {
    pub async fn custom_power(&self) -> Result<CustomPower, HalError> {
        self.run(|context| inspect(context.lenovo.as_ref().map_err(Clone::clone)?))
            .await
    }

    pub async fn set_custom_mode(&self) -> Result<(), HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let game = path::<GameZone>(wmi, GAME_ZONE)?;
            let other = path::<OtherMethod>(wmi, OTHER_METHOD)?;
            if read_capability(wmi, &other, MODE_MASK_ID)? & CUSTOM_MODE_BIT == 0 || {
                let tuning = inspect(wmi)?;
                tuning.limits.is_empty() && tuning.fan_full_speed.is_none()
            } {
                return Err(HalError::Unsupported);
            }
            check_ac()?;
            write_game_zone(wmi, &game, CUSTOM_MODE)?;
            confirm(
                || read_game_zone(wmi, &game, "GetSmartFanMode"),
                CUSTOM_MODE,
            )
        })
        .await
    }

    pub async fn set_power_limit(&self, limit: PowerLimit, watts: u32) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let settings = inspect(wmi)?;
            if !settings.active || settings.limits.is_empty() {
                return Err(HalError::Unsupported);
            }
            crate::validate_power_limit(&settings.limits, limit, watts)?;
            let current = settings
                .limits
                .iter()
                .find(|value| value.limit == limit)
                .ok_or(HalError::Unsupported)?;
            if watts == current.watts {
                return Ok(());
            }
            check_ac()?;
            match settings.version {
                ControllerVersion::V1 => {
                    let method = legacy_method(limit).ok_or(HalError::Unsupported)?;
                    let object = instance(wmi, method.class)?;
                    invoke(
                        wmi,
                        &object,
                        method.class,
                        method.write,
                        &[("value", watts)],
                    )?;
                    confirm(|| legacy_range(wmi, limit).map(|value| value.watts), watts)
                }
                ControllerVersion::V2 => {
                    let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
                    let id = method_id(range_id(limit));
                    invoke(
                        wmi,
                        &object,
                        OTHER_METHOD,
                        "SetFeatureValue",
                        &[("IDs", id), ("value", watts)],
                    )?;
                    confirm(|| read_capability(wmi, &object, id), watts)
                }
            }
        })
        .await
    }
}

fn inspect(wmi: &WMIConnection) -> Result<CustomPower, HalError> {
    let game = path::<GameZone>(wmi, GAME_ZONE)?;
    let mode = read_game_zone(wmi, &game, "GetSmartFanMode")?;
    let active = mode == CUSTOM_MODE;
    let (version, limits) = match modern_ranges(wmi, active) {
        Ok(limits) => (ControllerVersion::V2, limits),
        Err(HalError::Unsupported) => {
            let limits: Vec<_> = LEGACY_LIMITS
                .into_iter()
                .filter_map(|limit| legacy_range(wmi, limit).ok())
                .collect();
            if limits.is_empty() {
                return Err(HalError::Unsupported);
            }
            (ControllerVersion::V1, limits)
        }
        Err(error) => return Err(error),
    };
    let fan_full_speed = read_full_speed(wmi).ok();
    let fan_table = fan_full_speed.and_then(|_| {
        let object = instance(wmi, FAN_METHOD).ok()?;
        read_fan_table(wmi, &object).ok()
    });
    let firmware_fans = firmware_fans(wmi).unwrap_or_default();
    if limits.is_empty() && firmware_fans.is_empty() && fan_full_speed.is_none() {
        return Err(HalError::Unsupported);
    }
    Ok(CustomPower {
        version,
        active,
        limits,
        firmware_fans,
        fan_full_speed,
        fan_table,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CapabilityRange {
    #[serde(rename = "IDs")]
    id: u32,
    active: bool,
    capability: u32,
    min_value: u32,
    max_value: u32,
    step: u32,
    default_value: u32,
}

#[derive(Deserialize)]
struct DiscreteValue {
    #[serde(rename = "IDs")]
    id: u32,
    #[serde(rename = "Value")]
    value: u32,
}

fn modern_ranges(wmi: &WMIConnection, active: bool) -> Result<Vec<LimitState>, HalError> {
    let rows: Vec<CapabilityRange> = wmi
        .raw_query("SELECT * FROM LENOVO_CAPABILITY_DATA_01")
        .map_err(wmi_error)?;
    if rows.is_empty() {
        return Err(HalError::Unsupported);
    }
    let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
    let discrete = if rows.iter().any(|r| {
        r.step == 0
            && r.capability & 7 == 7
            && PowerLimit::ALL.iter().any(|&limit| range_id(limit) == r.id)
    }) {
        wmi.raw_query("SELECT * FROM LENOVO_DISCRETE_DATA")
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut limits = Vec::with_capacity(PowerLimit::ALL.len());
    for limit in PowerLimit::ALL {
        let id = range_id(limit);
        let mut candidates = rows
            .iter()
            .filter(|row| row.active && row.id == id && row.capability & 7 == 7);
        if let Some(row) = candidates.next()
            && candidates.next().is_none()
            && let Ok(watts) = read_capability(wmi, &object, method_id(id))
        {
            let steps = if row.step == 0 {
                discrete_steps(row.id, &discrete)
            } else {
                Vec::new()
            };
            let (min_watts, max_watts) = if row.step == 0 {
                let (Some(&min), Some(&max)) = (steps.first(), steps.last()) else {
                    continue;
                };
                (min, max)
            } else {
                (row.min_value, row.max_value)
            };
            // A non-Custom mode can legitimately use a preset value outside the Custom range.
            let mut range = LimitState {
                limit,
                watts,
                min_watts,
                max_watts,
                step_watts: row.step,
                default_watts: row.default_value,
                steps,
                extreme_watts: mode_value(&rows, id, EXTREME_MODE)
                    .or_else(|| mode_value(&rows, id, PERFORMANCE_MODE)),
            };
            if !active && !range.accepts(watts) {
                range.watts = range.default_watts;
            }
            if let Ok(range) = valid_range(range) {
                limits.push(range);
            }
        }
    }
    Ok(limits)
}

const EXTREME_MODE: u32 = 0xe0;
const PERFORMANCE_MODE: u32 = 0x03;

/// The firmware value of `custom_id` (mode byte `0xff`) in another thermal mode.
fn mode_value(rows: &[CapabilityRange], custom_id: u32, mode: u32) -> Option<u32> {
    let id = (custom_id & 0xffff_00ff) | (mode << 8);
    let mut matches = rows.iter().filter(|row| row.id == id);
    let row = matches.next()?;
    matches.next().is_none().then_some(row.default_value)
}

fn discrete_steps(id: u32, values: &[DiscreteValue]) -> Vec<u32> {
    let mut steps: Vec<_> = values
        .iter()
        .filter_map(|entry| (entry.id == id).then_some(entry.value))
        .collect();
    steps.sort_unstable();
    steps.dedup();
    steps
}

const fn method_id(id: u32) -> u32 {
    id & CAPABILITY_ID_MASK
}

const fn range_id(limit: PowerLimit) -> u32 {
    match limit {
        PowerLimit::CpuPl1 => 0x0102_ff00,
        PowerLimit::CpuPl2 => 0x0101_ff00,
        PowerLimit::GpuTgp => 0x0202_ff00,
        PowerLimit::CpuPeak => 0x0103_ff00,
        PowerLimit::CpuCrossLoad => 0x0106_ff00,
        PowerLimit::CpuTempLimit => 0x0104_ff00,
        PowerLimit::GpuBoost => 0x0201_ff00,
        PowerLimit::GpuTempLimit => 0x0203_ff00,
        PowerLimit::GpuTppOffset => 0x0204_ff00,
        PowerLimit::GpuToCpuBoost => 0x020b_ff00,
    }
}

struct LegacyMethod {
    class: &'static str,
    read: &'static str,
    write: &'static str,
    current_field: &'static str,
    min_field: &'static str,
    max_field: &'static str,
    read_default: &'static str,
    default_field: &'static str,
}

const fn legacy_method(limit: PowerLimit) -> Option<LegacyMethod> {
    Some(match limit {
        PowerLimit::CpuPl1 => LegacyMethod {
            class: CPU_METHOD,
            read: "CPU_Get_LongTerm_PowerLimit",
            write: "CPU_Set_LongTerm_PowerLimit",
            current_field: "CurrentLongTerm_PowerLimit",
            min_field: "MinLongTerm_PowerLimit",
            max_field: "MaxLongTerm_PowerLimit",
            read_default: "CPU_Get_Default_PowerLimit",
            default_field: "DefaultLongTermPowerlimit",
        },
        PowerLimit::CpuPl2 => LegacyMethod {
            class: CPU_METHOD,
            read: "CPU_Get_ShortTerm_PowerLimit",
            write: "CPU_Set_ShortTerm_PowerLimit",
            current_field: "CurrentShortTerm_PowerLimit",
            min_field: "MinShortTerm_PowerLimit",
            max_field: "MaxShortTerm_PowerLimit",
            read_default: "CPU_Get_Default_PowerLimit",
            default_field: "DefaultShortTermPowerlimit",
        },
        PowerLimit::GpuTgp => LegacyMethod {
            class: GPU_METHOD,
            read: "GPU_Get_cTGP_PowerLimit",
            write: "GPU_Set_cTGP_PowerLimit",
            current_field: "Current_cTGP_PowerLimit",
            min_field: "Min_cTGP_PowerLimit",
            max_field: "Max_cTGP_PowerLimit",
            read_default: "GPU_Get_Default_PPAB_cTGP_PowerLimit",
            default_field: "Default_cTGP_Powerlimit",
        },
        _ => return None,
    })
}

fn legacy_range(wmi: &WMIConnection, limit: PowerLimit) -> Result<LimitState, HalError> {
    let method = legacy_method(limit).ok_or(HalError::Unsupported)?;
    let object = instance(wmi, method.class)?;
    let values = wmi
        .exec_method(&object, method.read, None)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?;
    let defaults = wmi
        .exec_method(&object, method.read_default, None)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?;
    valid_range(LimitState {
        limit,
        watts: read_number(&values, method.current_field)?,
        min_watts: read_number(&values, method.min_field)?,
        max_watts: read_number(&values, method.max_field)?,
        step_watts: read_number(&values, "step")?,
        default_watts: read_number(&defaults, method.default_field)?,
        steps: Vec::new(),
        extreme_watts: None,
    })
}

fn valid_range(range: LimitState) -> Result<LimitState, HalError> {
    if !range.accepts(range.default_watts) || !range.accepts(range.watts) {
        return Err(HalError::Unsupported);
    }
    Ok(range)
}

#[derive(Deserialize)]
struct FanData {
    #[serde(rename = "Active")]
    active: bool,
    #[serde(rename = "Mode")]
    mode: u16,
    #[serde(rename = "Fan_Id")]
    fan: u16,
    #[serde(rename = "Sensor_ID")]
    sensor: u32,
    #[serde(rename = "CurrentFanMinSpeed")]
    min_speed: u16,
    #[serde(rename = "CurrentFanMaxSpeed")]
    max_speed: u16,
    #[serde(rename = "SensorTable_Data")]
    temperatures: Vec<u16>,
    #[serde(rename = "FanTable_Data")]
    speeds: Vec<u16>,
}

fn firmware_fans(wmi: &WMIConnection) -> Result<Vec<FirmwareFan>, HalError> {
    let rows: Vec<FanData> = wmi
        .raw_query("SELECT * FROM LENOVO_FAN_TABLE_DATA")
        .map_err(wmi_error)?;
    Ok(rows
        .into_iter()
        .filter(|row| {
            row.active && row.mode == CUSTOM_MODE as u16 && row.min_speed <= row.max_speed
        })
        .filter(|row| !row.temperatures.is_empty() && row.temperatures.len() == row.speeds.len())
        .take(16)
        .map(|row| FirmwareFan {
            fan: row.fan,
            sensor: row.sensor,
            min_speed: row.min_speed,
            max_speed: row.max_speed,
            temperatures: row.temperatures,
            speeds: row.speeds,
        })
        .collect())
}

pub(super) fn instance(wmi: &WMIConnection, class: &str) -> Result<String, HalError> {
    #[derive(Deserialize)]
    struct Instance {
        #[serde(rename = "__Path")]
        path: String,
    }
    super::single::<Instance>(wmi, &format!("SELECT * FROM {class}")).map(|instance| instance.path)
}

pub(super) fn invoke(
    wmi: &WMIConnection,
    object: &str,
    class: &str,
    method: &str,
    values: &[(&'static str, u32)],
) -> Result<(), HalError> {
    let values: Vec<_> = values
        .iter()
        .map(|&(name, value)| (name, Variant::UI4(value)))
        .collect();
    let output = call_method(wmi, object, class, method, values)?;
    verify_return_code(output.as_ref(), method)
}

pub(super) fn confirm(
    mut read: impl FnMut() -> Result<u32, HalError>,
    target: u32,
) -> Result<(), HalError> {
    for _ in 0..10 {
        if read()? == target {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err(HalError::Backend("firmware readback did not match".into()))
}

fn check_ac() -> Result<(), HalError> {
    if power_status()?.ACLineStatus != 1 {
        return Err(HalError::RequiresAc);
    }
    Ok(())
}

impl WmiHandle {
    pub async fn set_fan_full_speed(&self, enabled: bool) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            check_custom_ac(wmi)?;
            let previous = read_full_speed(wmi)?;
            if previous == enabled {
                return Ok(());
            }
            match write_full_speed(wmi, enabled) {
                Ok(()) => Ok(()),
                Err(error) => {
                    if !read_full_speed(wmi).is_ok_and(|value| value == previous) {
                        check_custom_ac(wmi)?;
                        write_full_speed(wmi, previous).map_err(|restore| {
                            HalError::Backend(format!(
                                "{error}; could not restore fan full speed: {restore}"
                            ))
                        })?;
                    }
                    Err(error)
                }
            }
        })
        .await
    }

    pub async fn set_fan_table(&self, levels: [u16; 10]) -> Result<(), HalError> {
        validate_fan_table(&levels)?;
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            check_custom_ac(wmi)?;
            let object = instance(wmi, FAN_METHOD)?;
            let before = read_fan_table(wmi, &object)?;
            let full_speed = read_full_speed(wmi)?;
            // Check that the firmware exposes a setter before turning off full speed.
            wmi.get_object(FAN_METHOD)
                .map_err(wmi_error)?
                .get_method("Fan_Set_Table")
                .map_err(wmi_error)?
                .ok_or(HalError::Unsupported)?;
            if before == levels && !full_speed {
                return Ok(());
            }
            let result = (|| {
                if full_speed {
                    write_full_speed(wmi, false)?;
                }
                check_custom_ac(wmi)?;
                write_fan_table(wmi, &object, levels)
            })();
            if let Err(error) = result {
                let restore = (|| {
                    check_custom_ac(wmi)?;
                    if !read_fan_table(wmi, &object).is_ok_and(|value| value == before) {
                        if read_full_speed(wmi)? {
                            write_full_speed(wmi, false)?;
                        }
                        write_fan_table(wmi, &object, before)?;
                    }
                    if read_full_speed(wmi)? != full_speed {
                        write_full_speed(wmi, full_speed)?;
                    }
                    Ok::<(), HalError>(())
                })();
                if let Err(restore) = restore {
                    return Err(HalError::Backend(format!(
                        "{error}; could not restore fan state: {restore}"
                    )));
                }
                return Err(error);
            }
            Ok(())
        })
        .await
    }
}

fn check_custom_ac(wmi: &WMIConnection) -> Result<(), HalError> {
    check_ac()?;
    let game = path::<GameZone>(wmi, GAME_ZONE)?;
    if read_game_zone(wmi, &game, "GetSmartFanMode")? != CUSTOM_MODE {
        return Err(HalError::Unsupported);
    }
    Ok(())
}

fn read_full_speed(wmi: &WMIConnection) -> Result<bool, HalError> {
    let other = path::<OtherMethod>(wmi, OTHER_METHOD)?;
    match read_capability(wmi, &other, FAN_FULL_SPEED_ID)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HalError::Unsupported),
    }
}

fn write_full_speed(wmi: &WMIConnection, state: bool) -> Result<(), HalError> {
    let other = path::<OtherMethod>(wmi, OTHER_METHOD)?;
    invoke(
        wmi,
        &other,
        OTHER_METHOD,
        "SetFeatureValue",
        &[("IDs", FAN_FULL_SPEED_ID), ("value", state.into())],
    )?;
    confirm(|| read_full_speed(wmi).map(u32::from), state.into())
}

fn read_fan_table(wmi: &WMIConnection, object: &str) -> Result<[u16; 10], HalError> {
    let output = call_method(
        wmi,
        object,
        FAN_METHOD,
        "Fan_Get_Table",
        [("FanID", Variant::UI1(1)), ("SensorID", Variant::UI1(1))],
    )?
    .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&output), "Fan_Get_Table")?;
    if read_number(&output, "FanTableSize")? != 10 {
        return Err(HalError::Unsupported);
    }
    let values = Vec::<u32>::try_from(output.get_property("FanTable").map_err(wmi_error)?)
        .map_err(wmi_error)?;
    let values = values.get(..10).ok_or(HalError::Unsupported)?;
    let mut levels = [0; 10];
    for (level, &raw) in levels.iter_mut().zip(values) {
        *level = u16::try_from(raw).map_err(|_| HalError::Unsupported)?;
    }
    validate_fan_table(&levels).map_err(|_| HalError::Unsupported)?;
    Ok(levels)
}

fn fan_payload(levels: [u16; 10]) -> [u8; 64] {
    let mut payload = [0; 64];
    payload[0] = 1;
    payload[2..6].copy_from_slice(&10u32.to_le_bytes());
    for (i, level) in levels.into_iter().enumerate() {
        let offset = 6 + 2 * i;
        payload[offset..offset + 2].copy_from_slice(&level.to_le_bytes());
    }
    payload
}

fn write_fan_table(wmi: &WMIConnection, object: &str, levels: [u16; 10]) -> Result<(), HalError> {
    let output = call_method(
        wmi,
        object,
        FAN_METHOD,
        "Fan_Set_Table",
        [("FanTable", fan_payload(levels).to_vec().into())],
    )?;
    verify_return_code(output.as_ref(), "Fan_Set_Table")?;
    // Poll the readback only; do not repeatedly send writes while the EC is settling.
    for _ in 0..3 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let first = read_fan_table(wmi, object);
        std::thread::sleep(std::time::Duration::from_millis(100));
        if first.is_ok_and(|value| value == levels)
            && read_fan_table(wmi, object).is_ok_and(|value| value == levels)
        {
            return Ok(());
        }
    }
    Err(HalError::Backend(
        "fan table did not match on two consecutive reads".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_only_the_mode_byte() {
        assert_eq!(method_id(range_id(PowerLimit::CpuPl1)), 0x0102_0000);
        assert_eq!(method_id(0x0403_ff02), 0x0403_0002);
    }

    #[test]
    fn discrete_steps_keep_only_exact_custom_id_and_remove_duplicates() {
        let id = range_id(PowerLimit::GpuBoost);
        let values = [
            DiscreteValue { id, value: 15 },
            DiscreteValue { id, value: 5 },
            DiscreteValue {
                id: method_id(id),
                value: 10,
            },
            DiscreteValue { id, value: 15 },
        ];
        assert_eq!(discrete_steps(id, &values), vec![5, 15]);
        assert!(discrete_steps(range_id(PowerLimit::GpuTgp), &values).is_empty());
    }

    #[test]
    fn fan_payload_has_exact_header_and_padding() {
        let payload = fan_payload(legion_common::DEFAULT_FAN_TABLE);
        assert_eq!(payload.len(), 64);
        assert_eq!(&payload[..6], &[1, 0, 10, 0, 0, 0]);
        assert_eq!(
            &payload[6..26],
            &[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0, 7, 0, 8, 0, 9, 0, 10, 0]
        );
        assert_eq!(&payload[26..], &[0; 38]);
        assert!(validate_fan_table(&[1; 10]).is_err());
        assert!(validate_fan_table(&[11; 10]).is_err());
        assert!(validate_fan_table(&[1, 2, 3, 4, 5, 6, 5, 8, 9, 10]).is_err());
        assert!(validate_fan_table(&legion_common::MIN_FAN_TABLE).is_ok());
    }
}
