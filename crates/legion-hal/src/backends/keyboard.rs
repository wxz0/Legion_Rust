use std::{
    fs::OpenOptions,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
};

use hidapi::{BusType, DeviceInfo, HidApi, HidDevice, HidError};
use legion_common::{Color, HalError, KeyboardKind};
use windows_sys::Win32::{
    Devices::HumanInterfaceDevice::{
        HIDP_CAPS, HIDP_STATUS_SUCCESS, HidD_FreePreparsedData, HidD_GetPreparsedData, HidP_GetCaps,
    },
    Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE},
};

const VENDOR_ITE: u16 = 0x048d;
const FOUR_ZONE_LENGTH: usize = 33;
const SPECTRUM_LENGTH: usize = 960;
const SPECTRUM_COMPATIBILITY: u8 = 0xd1;
const SPECTRUM_READ_BRIGHTNESS: u8 = 0xcd;
const SPECTRUM_WRITE_BRIGHTNESS: u8 = 0xce;

pub fn detect() -> Result<(KeyboardKind, Option<u8>), HalError> {
    let (device, kind) = open()?;
    let brightness = if kind == KeyboardKind::Spectrum {
        Some(spectrum_brightness(&device)?)
    } else {
        None
    };
    Ok((kind, brightness))
}

pub fn set_color(color: Color, brightness: u8) -> Result<(), HalError> {
    set_zones([color; 4], brightness)
}

pub fn set_zones(colors: [Color; 4], brightness: u8) -> Result<(), HalError> {
    let (device, kind) = open()?;
    if kind != KeyboardKind::FourZone {
        return Err(HalError::Unsupported);
    }
    device
        .send_feature_report(&four_zone_color(colors, brightness)?)
        .map_err(hid_error)
}

pub fn set_brightness(level: u8, colors: Option<[Color; 4]>) -> Result<(), HalError> {
    let (device, kind) = open()?;
    match kind {
        KeyboardKind::Spectrum if level <= 9 => {
            let mut output = spectrum_header(SPECTRUM_WRITE_BRIGHTNESS);
            output[4] = level;
            device.send_feature_report(&output).map_err(hid_error)?;
            for _ in 0..6 {
                if spectrum_brightness(&device)? == level {
                    return Ok(());
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            Err(HalError::Backend(
                "keyboard brightness readback did not match".into(),
            ))
        }
        KeyboardKind::FourZone => {
            let colors = colors.ok_or(HalError::Unsupported)?;
            device
                .send_feature_report(&four_zone_color(colors, level)?)
                .map_err(hid_error)
        }
        _ => Err(HalError::InvalidValue),
    }
}

fn open() -> Result<(HidDevice, KeyboardKind), HalError> {
    let api = HidApi::new().map_err(hid_error)?;
    let mut devices = api.device_list().filter_map(|info| {
        if info.vendor_id() != VENDOR_ITE || !matches!(info.bus_type(), BusType::Usb) {
            return None;
        }
        let kind = match feature_length(info)? {
            FOUR_ZONE_LENGTH if info.product_id() & 0xff00 == 0xc900 => KeyboardKind::FourZone,
            SPECTRUM_LENGTH => KeyboardKind::Spectrum,
            _ => return None,
        };
        let device = info.open_device(&api).ok()?;
        if kind == KeyboardKind::Spectrum
            && spectrum_get(&device, SPECTRUM_COMPATIBILITY).ok() != Some(0)
        {
            return None;
        }
        Some((device, kind))
    });
    let keyboard = devices.next().ok_or(HalError::Unsupported)?;
    if devices.next().is_some() {
        return Err(HalError::Backend(
            "ambiguous RGB keyboard interfaces".into(),
        ));
    }
    Ok(keyboard)
}

fn feature_length(info: &DeviceInfo) -> Option<usize> {
    let path = info.path().to_str().ok()?;
    let handle = OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
        .ok()?;
    let mut data = 0;
    // HID allocates preparsed descriptor data for the metadata-only handle.
    if !unsafe { HidD_GetPreparsedData(handle.as_raw_handle(), &mut data) } {
        return None;
    }
    let mut caps = HIDP_CAPS::default();
    let status = unsafe { HidP_GetCaps(data, &mut caps) };
    unsafe { HidD_FreePreparsedData(data) };
    (status == HIDP_STATUS_SUCCESS).then_some(usize::from(caps.FeatureReportByteLength))
}

fn four_zone_color(colors: [Color; 4], brightness: u8) -> Result<[u8; FOUR_ZONE_LENGTH], HalError> {
    if brightness > 2 {
        return Err(HalError::InvalidValue);
    }
    let mut report = [0; FOUR_ZONE_LENGTH];
    report[..5].copy_from_slice(&[0xcc, 0x16, u8::from(brightness != 0), 0, brightness]);
    for (output, color) in report[5..17].as_chunks_mut::<3>().0.iter_mut().zip(colors) {
        output.copy_from_slice(&[color.red, color.green, color.blue]);
    }
    Ok(report)
}

fn spectrum_header(operation: u8) -> [u8; SPECTRUM_LENGTH] {
    let mut report = [0; SPECTRUM_LENGTH];
    report[..4].copy_from_slice(&[7, operation, 0xc0, 3]);
    report
}

fn spectrum_get(device: &HidDevice, operation: u8) -> Result<u8, HalError> {
    device
        .send_feature_report(&spectrum_header(operation))
        .map_err(hid_error)?;
    let mut response = [0; SPECTRUM_LENGTH];
    response[0] = 7;
    let bytes = device
        .get_feature_report(&mut response)
        .map_err(hid_error)?;
    if bytes < 5 || response[0] != 7 || response[1] != operation {
        return Err(HalError::Backend("invalid Spectrum HID response".into()));
    }
    Ok(response[4])
}

fn spectrum_brightness(device: &HidDevice) -> Result<u8, HalError> {
    let level = spectrum_get(device, SPECTRUM_READ_BRIGHTNESS)?;
    if level > 9 {
        return Err(HalError::Backend("invalid Spectrum brightness".into()));
    }
    Ok(level)
}

fn hid_error(error: HidError) -> HalError {
    HalError::Backend(error.to_string())
}
