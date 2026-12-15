use legion_common::InstantBootMode;

use super::*;

const INSTANT_BOOT_AC: u32 = 0x0301_0001;
const INSTANT_BOOT_USB_PD: u32 = 0x0301_0002;

impl WmiHandle {
    pub async fn instant_boot(&self) -> Result<InstantBootMode, HalError> {
        self.run(|context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            if !advertises_both(wmi)? {
                return Err(HalError::Unsupported);
            }
            let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
            read(wmi, &object)
        })
        .await
    }

    pub async fn set_instant_boot(
        &self,
        mode: InstantBootMode,
    ) -> Result<InstantBootMode, HalError> {
        self.run(move |context| {
            let wmi = context.lenovo.as_ref().map_err(Clone::clone)?;
            if !advertises_both(wmi)? {
                return Err(HalError::Unsupported);
            }
            let object = path::<OtherMethod>(wmi, OTHER_METHOD)?;
            super::super::power_setting::update(
                mode,
                || read(wmi, &object),
                |target| write(wmi, &object, target),
            )?;
            Ok(mode)
        })
        .await
    }
}

fn advertises_both(wmi: &WMIConnection) -> Result<bool, HalError> {
    #[derive(Deserialize)]
    struct Capability {
        #[serde(rename = "IDs")]
        id: u32,
    }
    let capabilities: Vec<Capability> = wmi
        .raw_query("SELECT IDs FROM LENOVO_CAPABILITY_DATA_00")
        .map_err(wmi_error)?;
    let has_ac = capabilities.iter().any(|row| row.id == INSTANT_BOOT_AC);
    let has_usb_pd = capabilities.iter().any(|row| row.id == INSTANT_BOOT_USB_PD);
    Ok(has_ac && has_usb_pd)
}

fn read(wmi: &WMIConnection, object: &str) -> Result<InstantBootMode, HalError> {
    let ac = read_capability(wmi, object, INSTANT_BOOT_AC)?;
    let usb_pd = read_capability(wmi, object, INSTANT_BOOT_USB_PD)?;
    decode(ac, usb_pd)
}

fn write(wmi: &WMIConnection, object: &str, mode: InstantBootMode) -> Result<(), HalError> {
    let (ac, usb_pd) = encode(mode);
    for (id, value) in [(INSTANT_BOOT_AC, ac), (INSTANT_BOOT_USB_PD, usb_pd)] {
        let method = "SetFeatureValue";
        let output = call_method(
            wmi,
            object,
            OTHER_METHOD,
            method,
            [("IDs", Variant::UI4(id)), ("value", Variant::UI4(value))],
        )?;
        verify_return_code(output.as_ref(), method)?;
    }
    Ok(())
}

fn decode(ac: u32, usb_pd: u32) -> Result<InstantBootMode, HalError> {
    match (ac, usb_pd) {
        (0, 0) => Ok(InstantBootMode::Off),
        (1, 0) => Ok(InstantBootMode::AcAdapter),
        (0, 1) => Ok(InstantBootMode::UsbPowerDelivery),
        (1, 1) => Ok(InstantBootMode::AcAdapterAndUsbPowerDelivery),
        _ => Err(HalError::Unsupported),
    }
}

fn encode(mode: InstantBootMode) -> (u32, u32) {
    match mode {
        InstantBootMode::Off => (0, 0),
        InstantBootMode::AcAdapter => (1, 0),
        InstantBootMode::UsbPowerDelivery => (0, 1),
        InstantBootMode::AcAdapterAndUsbPowerDelivery => (1, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_all_instant_boot_modes_and_rejects_unknown_values() {
        for mode in [
            InstantBootMode::Off,
            InstantBootMode::AcAdapter,
            InstantBootMode::UsbPowerDelivery,
            InstantBootMode::AcAdapterAndUsbPowerDelivery,
        ] {
            let (ac, usb_pd) = encode(mode);
            assert_eq!(decode(ac, usb_pd).unwrap(), mode);
        }
        assert!(matches!(decode(2, 0), Err(HalError::Unsupported)));
        assert!(matches!(decode(0, 2), Err(HalError::Unsupported)));
    }
}
