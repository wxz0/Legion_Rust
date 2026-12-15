use legion_common::{
    ControllerVersion, CustomPower, FirmwareFan, GraphicsMode, HalError, LimitState, PowerLimit,
};
use serde::Deserialize;
use wmi::{IWbemClassWrapper, Variant, WMIConnection};

use super::{
    GAME_ZONE, GameZone, OTHER_METHOD, OtherMethod, WmiHandle, path, read_capability,
    read_game_zone, wmi_error, write_game_zone,
};
use crate::backends::power::power_status;

const CUSTOM_MODE: u32 = 255;
const CUSTOM_MODE_BIT: u32 = 1 << 16;
const MODE_MASK_ID: u32 = 0x0007_0000;
const CPU_METHOD: &str = "LENOVO_CPU_METHOD";
const GPU_METHOD: &str = "LENOVO_GPU_METHOD";
const LIMITS: [PowerLimit; 3] = [PowerLimit::CpuPl1, PowerLimit::CpuPl2, PowerLimit::GpuTgp];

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
            if read_capability(wmi, &other, MODE_MASK_ID)? & CUSTOM_MODE_BIT == 0
                || inspect(wmi)?.limits.is_empty()
            {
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
                    let method = legacy_method(limit);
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
                    let id = range_id(limit);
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

    pub async fn graphics_mode(&self) -> Result<GraphicsMode, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let game = path::<GameZone>(wmi, GAME_ZONE)?;
            graphics(wmi, &game)
        })
        .await
    }

    pub async fn set_graphics_mode(&self, mode: GraphicsMode) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<GameZone>(wmi, GAME_ZONE)?;
            if graphics(wmi, &object)? == mode {
                return Ok(());
            }
            check_ac()?;
            if mode == GraphicsMode::Discrete
                && read_game_zone(wmi, &object, "IsSupportIGPUMode")
                    .is_ok_and(|support| support != 0)
                && read_game_zone(wmi, &object, "GetIGPUModeStatus")? != 0
            {
                return Err(HalError::Conflict);
            }
            let data = u32::from(mode == GraphicsMode::Discrete);
            invoke(wmi, &object, GAME_ZONE, "SetGSyncStatus", &[("Data", data)])?;
            confirm(|| read_game_zone(wmi, &object, "GetGSyncStatus"), data)
        })
        .await
    }
}

fn graphics(wmi: &WMIConnection, object: &str) -> Result<GraphicsMode, HalError> {
    if read_game_zone(wmi, object, "IsSupportGSync")? == 0 {
        return Err(HalError::Unsupported);
    }
    match read_game_zone(wmi, object, "GetGSyncStatus")? {
        0 => Ok(GraphicsMode::Hybrid),
        1 => Ok(GraphicsMode::Discrete),
        _ => Err(HalError::Unsupported),
    }
}

fn inspect(wmi: &WMIConnection) -> Result<CustomPower, HalError> {
    let game = path::<GameZone>(wmi, GAME_ZONE)?;
    let mode = read_game_zone(wmi, &game, "GetSmartFanMode")?;
    let mut limits = modern_ranges(wmi).unwrap_or_default();
    let version = if limits.is_empty() {
        limits = LIMITS
            .into_iter()
            .filter_map(|limit| legacy_range(wmi, limit).ok())
            .collect();
        ControllerVersion::V1
    } else {
        ControllerVersion::V2
    };
    let firmware_fans = firmware_fans(wmi).unwrap_or_default();
    if limits.is_empty() && firmware_fans.is_empty() {
        return Err(HalError::Unsupported);
    }
    Ok(CustomPower {
        version,
        active: mode == CUSTOM_MODE,
        limits,
        firmware_fans,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CapabilityRange {
    #[serde(rename = "IDs")]
    id: u32,
    active: bool,
    min_value: u32,
    max_value: u32,
    step: u32,
    default_value: u32,
}

fn modern_ranges(wmi: &WMIConnection) -> Result<Vec<LimitState>, HalError> {
    let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
    let rows: Vec<CapabilityRange> = wmi
        .raw_query("SELECT * FROM LENOVO_CAPABILITY_DATA_01")
        .map_err(wmi_error)?;
    let mut limits = Vec::with_capacity(LIMITS.len());
    for limit in LIMITS {
        let id = range_id(limit);
        let mut candidates = rows.iter().filter(|row| row.active && row.id == id);
        if let Some(row) = candidates.next()
            && candidates.next().is_none()
            && let Ok(watts) = read_capability(wmi, &object, id)
            && let Ok(range) = valid_range(LimitState {
                limit,
                watts,
                min_watts: row.min_value,
                max_watts: row.max_value,
                step_watts: row.step,
                default_watts: row.default_value,
            })
        {
            limits.push(range);
        }
    }
    Ok(limits)
}

const fn range_id(limit: PowerLimit) -> u32 {
    match limit {
        PowerLimit::CpuPl1 => 0x0102_ff00,
        PowerLimit::CpuPl2 => 0x0101_ff00,
        PowerLimit::GpuTgp => 0x0202_ff00,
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

const fn legacy_method(limit: PowerLimit) -> LegacyMethod {
    match limit {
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
    }
}

fn legacy_range(wmi: &WMIConnection, limit: PowerLimit) -> Result<LimitState, HalError> {
    let method = legacy_method(limit);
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
    })
}

fn valid_range(range: LimitState) -> Result<LimitState, HalError> {
    if !range.accepts(range.default_watts)
        || !(range.min_watts..=range.max_watts).contains(&range.watts)
    {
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

fn instance(wmi: &WMIConnection, class: &str) -> Result<String, HalError> {
    #[derive(Deserialize)]
    struct Instance {
        #[serde(rename = "__Path")]
        path: String,
    }
    super::single::<Instance>(wmi, &format!("SELECT * FROM {class}")).map(|instance| instance.path)
}

fn invoke(
    wmi: &WMIConnection,
    object: &str,
    class: &str,
    method: &str,
    values: &[(&str, u32)],
) -> Result<(), HalError> {
    let input = wmi
        .get_object(class)
        .map_err(wmi_error)?
        .get_method(method)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?
        .spawn_instance()
        .map_err(wmi_error)?;
    for &(name, value) in values {
        input
            .put_property(name, Variant::UI4(value))
            .map_err(wmi_error)?;
    }
    if let Some(out) = wmi
        .exec_method(object, method, Some(&input))
        .map_err(wmi_error)?
        && out
            .list_properties()
            .map_err(wmi_error)?
            .iter()
            .any(|key| key.eq_ignore_ascii_case("ReturnValue"))
        && read_number(&out, "ReturnValue")? != 0
    {
        return Err(HalError::Backend(format!("{method} reported a failure")));
    }
    Ok(())
}

fn read_number(output: &IWbemClassWrapper, key: &str) -> Result<u32, HalError> {
    match output.get_property(key).map_err(wmi_error)? {
        Variant::UI4(value) => Ok(value),
        Variant::UI2(value) => Ok(value.into()),
        Variant::I4(value) => u32::try_from(value).map_err(|_| HalError::Unsupported),
        _ => Err(HalError::Unsupported),
    }
}

fn confirm(mut read: impl FnMut() -> Result<u32, HalError>, target: u32) -> Result<(), HalError> {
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
