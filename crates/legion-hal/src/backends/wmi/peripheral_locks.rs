use super::*;

const UTILITY: &str = "LENOVO_UTILITY_DATA";

#[derive(Deserialize)]
struct Utility {
    #[serde(rename = "__Path")]
    path: String,
}

impl From<Utility> for String {
    fn from(instance: Utility) -> Self {
        instance.path
    }
}

#[derive(Clone, Copy)]
pub enum GameZoneLock {
    WinKey,
    Touchpad,
}

impl GameZoneLock {
    fn methods(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::WinKey => (
                "IsSupportDisableWinKey",
                "GetWinKeyStatus",
                "SetWinKeyStatus",
            ),
            Self::Touchpad => ("IsSupportDisableTP", "GetTPStatus", "SetTPStatus"),
        }
    }
}

impl WmiHandle {
    pub async fn precision_touchpad_supported(&self) -> Result<bool, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<Utility>(wmi, UTILITY)?;
            let method = "GetIfSupportOrVersion";
            let output = call_method(
                wmi,
                &object,
                UTILITY,
                method,
                [("datatype", Variant::UI4(0x12))],
            )?
            .ok_or(HalError::Unsupported)?;
            verify_return_code(Some(&output), method)?;
            Ok(read_number(&output, "Data")? >= 0x18)
        })
        .await
    }

    pub async fn peripheral_lock(&self, lock: GameZoneLock) -> Result<bool, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<GameZone>(wmi, GAME_ZONE)?;
            let (support, get, _) = lock.methods();
            ensure_support(wmi, &object, support)?;
            read_lock(wmi, &object, get)
        })
        .await
    }

    pub async fn set_peripheral_lock(
        &self,
        lock: GameZoneLock,
        enabled: bool,
    ) -> Result<(), HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<GameZone>(wmi, GAME_ZONE)?;
            let (support, get, set) = lock.methods();
            ensure_support(wmi, &object, support)?;
            super::super::power_setting::update(
                enabled,
                || read_lock(wmi, &object, get),
                |value| {
                    let out = call_method(
                        wmi,
                        &object,
                        GAME_ZONE,
                        set,
                        [("Data", Variant::UI4(u32::from(value)))],
                    )?;
                    verify_return_code(out.as_ref(), set)
                },
            )
        })
        .await
    }
}

fn ensure_support(wmi: &WMIConnection, object: &str, method: &str) -> Result<(), HalError> {
    (read_data(wmi, object, method)? > 0)
        .then_some(())
        .ok_or(HalError::Unsupported)
}

fn read_lock(wmi: &WMIConnection, object: &str, method: &str) -> Result<bool, HalError> {
    match read_data(wmi, object, method)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HalError::Unsupported),
    }
}

fn read_data(wmi: &WMIConnection, object: &str, method: &str) -> Result<u32, HalError> {
    let output = wmi
        .exec_method(object, method, None)
        .map_err(wmi_error)?
        .ok_or(HalError::Unsupported)?;
    verify_return_code(Some(&output), method)?;
    read_number(&output, "Data")
}
