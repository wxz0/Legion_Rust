use super::*;

const FLIP_TO_START: u32 = 0x0003_0000;

impl WmiHandle {
    pub async fn flip_to_start(&self) -> Result<bool, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
            read(wmi, &object)
        })
        .await
    }

    pub async fn set_flip_to_start(&self, enabled: bool) -> Result<bool, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
            super::super::power_setting::update(
                enabled,
                || read(wmi, &object),
                |value| {
                    let method = "SetFeatureValue";
                    let output = call_method(
                        wmi,
                        &object,
                        OTHER_METHOD,
                        method,
                        [
                            ("IDs", Variant::UI4(FLIP_TO_START)),
                            ("value", Variant::UI4(value.into())),
                        ],
                    )?;
                    verify_return_code(output.as_ref(), method)
                },
            )?;
            Ok(enabled)
        })
        .await
    }
}

fn read(wmi: &WMIConnection, object: &str) -> Result<bool, HalError> {
    match read_capability(wmi, object, FLIP_TO_START)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(HalError::Unsupported),
    }
}
