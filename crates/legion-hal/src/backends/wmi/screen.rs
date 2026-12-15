use std::time::Duration;

use legion_common::{HalError, ScreenBrightness};
use serde::Deserialize;
use wmi::{Variant, WMIConnection};

use super::{WmiHandle, single, wmi_error};

const METHODS: &str = "WmiMonitorBrightnessMethods";
const SET_BRIGHTNESS: &str = "WmiSetBrightness";

impl WmiHandle {
    pub async fn screen_brightness(&self) -> Result<ScreenBrightness, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            active_panel(wmi).map(|(state, _, _)| state)
        })
        .await
    }

    pub async fn set_screen_brightness(&self, percent: u8) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            if super::super::power::power_status()?.ACLineStatus != 1 {
                return Err(HalError::RequiresAc);
            }
            let (state, instance, path) = active_panel(wmi)?;
            if !state.levels.contains(&percent) {
                return Err(HalError::InvalidValue);
            }
            if state.percent == percent {
                return Ok(());
            }
            let input = wmi
                .get_object(METHODS)
                .map_err(wmi_error)?
                .get_method(SET_BRIGHTNESS)
                .map_err(wmi_error)?
                .ok_or(HalError::Unsupported)?
                .spawn_instance()
                .map_err(wmi_error)?;
            input
                .put_property("Timeout", Variant::UI4(0))
                .map_err(wmi_error)?;
            input
                .put_property("Brightness", Variant::UI1(percent))
                .map_err(wmi_error)?;
            let output = wmi
                .exec_method(&path, SET_BRIGHTNESS, Some(&input))
                .map_err(wmi_error)?
                .ok_or_else(|| HalError::Backend("WmiSetBrightness returned no result".into()))?;
            let result = output.get_property("ReturnValue").map_err(wmi_error)?;
            if !matches!(result, Variant::UI4(0) | Variant::I4(0)) {
                return Err(HalError::Backend(format!(
                    "WmiSetBrightness returned {result:?}"
                )));
            }
            for attempt in 0..6 {
                if attempt > 0 {
                    std::thread::sleep(Duration::from_millis(60));
                }
                let reading = current_panel(wmi)?;
                if !reading.instance_name.eq_ignore_ascii_case(&instance) {
                    return Err(HalError::Unsupported);
                }
                if reading.current_brightness == percent {
                    return Ok(());
                }
            }
            Err(HalError::Backend(
                "Windows did not confirm the requested brightness".into(),
            ))
        })
        .await
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PanelReading {
    instance_name: String,
    current_brightness: u8,
    level: Vec<u8>,
}

fn current_panel(wmi: &WMIConnection) -> Result<PanelReading, HalError> {
    // With no active panel or more than one candidate we cannot safely target one.
    single(
        wmi,
        "SELECT InstanceName, CurrentBrightness, Level FROM WmiMonitorBrightness WHERE Active = TRUE",
    )
}

fn active_panel(wmi: &WMIConnection) -> Result<(ScreenBrightness, String, String), HalError> {
    #[derive(Deserialize)]
    struct PanelMethods {
        #[serde(rename = "InstanceName")]
        instance_name: String,
        #[serde(rename = "__Path")]
        path: String,
    }
    let reading = current_panel(wmi)?;
    let methods: PanelMethods = single(
        wmi,
        "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active = TRUE",
    )?;
    if !reading
        .instance_name
        .eq_ignore_ascii_case(&methods.instance_name)
        || reading.current_brightness > 100
    {
        return Err(HalError::Unsupported);
    }
    let mut levels = reading.level;
    levels.retain(|level| *level <= 100);
    levels.sort_unstable();
    levels.dedup();
    if levels.is_empty() {
        return Err(HalError::Unsupported);
    }
    Ok((
        ScreenBrightness {
            percent: reading.current_brightness,
            levels,
        },
        reading.instance_name,
        methods.path,
    ))
}
