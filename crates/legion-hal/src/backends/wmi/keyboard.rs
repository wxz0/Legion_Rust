use std::{thread, time::Duration};

use legion_common::HalError;
use serde::Deserialize;
use wmi::{Variant, WMIConnection};

use super::{WmiHandle, path, single, wmi_error};

const METHODS: &str = "LENOVO_LIGHTING_METHOD";
const GET_STATUS: &str = "Get_Lighting_Current_Status";
const SET_STATUS: &str = "Set_Lighting_Current_Status";
const MAX_LEVEL: u8 = 2;
const WHITE_KEYBOARD: u8 = 0;
const LOGO: u8 = 3;

impl WmiHandle {
    pub async fn logo_light(&self) -> Result<bool, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            read_logo(wmi, &logo_path(wmi)?)
        })
        .await
    }

    pub async fn set_logo_light(&self, enabled: bool) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = logo_path(wmi)?;
            super::super::power_setting::update(
                enabled,
                || read_logo(wmi, &path),
                |state| {
                    lighting_call(
                        wmi,
                        &path,
                        SET_STATUS,
                        LOGO,
                        &[
                            ("Current_State_Type", state.into()),
                            ("Current_Brightness_Level", 0),
                        ],
                    )?;
                    Ok(())
                },
            )
        })
        .await
    }

    pub async fn probe_white_keyboard(&self) -> Result<(u8, u8), HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = white_keyboard_path(wmi)?;
            Ok((read_level(wmi, &path)?, MAX_LEVEL))
        })
        .await
    }

    pub async fn white_keyboard_level(&self) -> Result<u8, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            read_level(wmi, &path::<LightingMethod>(wmi, METHODS)?)
        })
        .await
    }

    pub async fn set_white_keyboard(&self, level: u8) -> Result<(), HalError> {
        if level > MAX_LEVEL {
            return Err(HalError::InvalidValue);
        }
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let path = white_keyboard_path(wmi)?;
            if read_level(wmi, &path)? == level {
                return Ok(());
            }
            lighting_call(
                wmi,
                &path,
                SET_STATUS,
                WHITE_KEYBOARD,
                &[
                    ("Current_State_Type", 0),
                    ("Current_Brightness_Level", level + 1),
                ],
            )?;
            for attempt in 0..6 {
                if attempt > 0 {
                    thread::sleep(Duration::from_millis(50));
                }
                if read_level(wmi, &path)? == level {
                    return Ok(());
                }
            }
            Err(HalError::Backend(
                "white keyboard brightness readback did not match".into(),
            ))
        })
        .await
    }
}

#[derive(Deserialize)]
struct LightingMethod {
    #[serde(rename = "__Path")]
    path: String,
}

impl From<LightingMethod> for String {
    fn from(value: LightingMethod) -> Self {
        value.path
    }
}

fn logo_path(wmi: &WMIConnection) -> Result<String, HalError> {
    single::<LightingMethod>(
        wmi,
        "SELECT * FROM LENOVO_LIGHTING_DATA WHERE Active = TRUE AND Lighting_ID = 3 AND Control_Interface = 1 AND Lighting_Type = 0 AND State_Type_Num = 2",
    )?;
    path::<LightingMethod>(wmi, METHODS)
}

fn read_logo(wmi: &WMIConnection, path: &str) -> Result<bool, HalError> {
    let output = lighting_call(wmi, path, GET_STATUS, LOGO, &[])?.ok_or(HalError::Unsupported)?;
    match output
        .get_property("Current_State_Type")
        .map_err(wmi_error)?
    {
        Variant::UI1(0) | Variant::UI4(0) | Variant::I4(0) => Ok(false),
        Variant::UI1(1) | Variant::UI4(1) | Variant::I4(1) => Ok(true),
        _ => Err(HalError::Unsupported),
    }
}

fn white_keyboard_path(wmi: &WMIConnection) -> Result<String, HalError> {
    // Confirm the firmware advertises a white keyboard, not another lighting zone.
    single::<LightingMethod>(
        wmi,
        "SELECT * FROM LENOVO_LIGHTING_DATA WHERE Lighting_ID = 0 AND Control_Interface = 0 AND Lighting_Type = 1",
    )?;
    path::<LightingMethod>(wmi, METHODS)
}

fn read_level(wmi: &WMIConnection, path: &str) -> Result<u8, HalError> {
    let output = lighting_call(wmi, path, GET_STATUS, WHITE_KEYBOARD, &[])?
        .ok_or_else(|| HalError::Backend("Lenovo Lighting returned no brightness".into()))?;
    let reading = output
        .get_property("Current_Brightness_Level")
        .map_err(wmi_error)?;
    let raw = match reading {
        Variant::UI1(level) => Some(level),
        Variant::UI4(level) => u8::try_from(level).ok(),
        Variant::I4(level) => u8::try_from(level).ok(),
        _ => None,
    };
    raw.filter(|level| (1..=MAX_LEVEL + 1).contains(level))
        .map(|level| level - 1)
        .ok_or_else(|| HalError::Backend("invalid Lenovo Lighting brightness".into()))
}

fn lighting_call(
    wmi: &WMIConnection,
    path: &str,
    method: &str,
    lighting_id: u8,
    properties: &[(&str, u8)],
) -> Result<Option<wmi::IWbemClassWrapper>, HalError> {
    let input = wmi
        .get_object(METHODS)
        .map_err(wmi_error)?
        .get_method(method)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?
        .spawn_instance()
        .map_err(wmi_error)?;
    input
        .put_property("Lighting_ID", Variant::UI1(lighting_id))
        .map_err(wmi_error)?;
    for &(name, value) in properties {
        input
            .put_property(name, Variant::UI1(value))
            .map_err(wmi_error)?;
    }
    let output = wmi
        .exec_method(path, method, Some(&input))
        .map_err(wmi_error)?;
    if let Some(result) = &output
        && result
            .list_properties()
            .map_err(wmi_error)?
            .iter()
            .any(|name| name.eq_ignore_ascii_case("ReturnValue"))
    {
        let code = result.get_property("ReturnValue").map_err(wmi_error)?;
        if !matches!(
            code,
            Variant::Bool(true)
                | Variant::UI4(0)
                | Variant::I4(0)
                | Variant::UI1(0)
                | Variant::Null
                | Variant::Empty
        ) {
            return Err(HalError::Backend(format!("{method} returned {code:?}")));
        }
    }
    Ok(output)
}
