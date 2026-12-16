use std::{ptr::null_mut, thread, time::Duration};

use legion_common::{DisplayState, HalError};
use windows_sys::Win32::{
    Devices::Display::{
        DISPLAYCONFIG_ADAPTER_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
        DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL, DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
        GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    },
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID},
    Graphics::Gdi::{
        CDS_TEST, ChangeDisplaySettingsExW, DEVMODEW, DISP_CHANGE_SUCCESSFUL,
        DISPLAY_DEVICE_PRIMARY_DEVICE, DISPLAY_DEVICEW, DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS,
        EnumDisplayDevicesW, EnumDisplaySettingsW,
    },
};

struct Target {
    path: DISPLAYCONFIG_PATH_INFO,
    gdi_name: [u16; 32],
    monitor_path: String,
    friendly_name: String,
    internal: bool,
}

pub struct Readings {
    pub display: Option<DisplayState>,
    pub hdr: Option<bool>,
    pub panel: Option<String>,
}

pub fn readings() -> Readings {
    let Ok(target) = preferred_target() else {
        return Readings {
            display: None,
            hdr: None,
            panel: None,
        };
    };
    let source = name_ptr(target.as_ref());
    Readings {
        display: status_for(source).ok(),
        hdr: target.as_ref().and_then(|target| read_hdr(target).ok()),
        panel: target
            .as_ref()
            .map(|target| {
                target
                    .monitor_path
                    .split('#')
                    .nth(1)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(&target.friendly_name)
                    .to_owned()
            })
            .filter(|name| !name.is_empty()),
    }
}

fn status_for(source: *const u16) -> Result<DisplayState, HalError> {
    let current = current_mode(source)?;
    let mut rates_hz: Vec<_> = compatible_modes(source, &current)
        .map(|mode| mode.dmDisplayFrequency)
        .collect();
    rates_hz.push(current.dmDisplayFrequency);
    rates_hz.sort_unstable();
    rates_hz.dedup();
    Ok(DisplayState {
        refresh_hz: current.dmDisplayFrequency,
        rates_hz,
    })
}

pub fn set_refresh_rate(hz: u32) -> Result<(), HalError> {
    require_ac()?;
    let target = preferred_target()?;
    set_rate(name_ptr(target.as_ref()), hz)
}

pub fn cycle_internal_refresh() -> Result<(), HalError> {
    require_ac()?;
    let target = preferred_target()?
        .filter(|target| target.internal)
        .ok_or(HalError::Unsupported)?;
    let source = target.gdi_name.as_ptr();
    let display = status_for(source)?;
    if display.rates_hz.len() < 2 {
        return Err(HalError::Unsupported);
    }
    let index = display
        .rates_hz
        .iter()
        .position(|hz| *hz == display.refresh_hz)
        .ok_or(HalError::Unsupported)?;
    set_rate(
        source,
        display.rates_hz[(index + 1) % display.rates_hz.len()],
    )
}

pub fn set_hdr(enabled: bool) -> Result<(), HalError> {
    require_ac()?;
    let target = preferred_target()?.ok_or(HalError::Unsupported)?;
    let initial = read_hdr(&target)?;
    if enabled == initial {
        return Ok(());
    }
    let source = target.gdi_name.as_ptr();
    let rate = current_mode(source)?.dmDisplayFrequency;
    let apply = |value| -> Result<(), HalError> {
        let current = preferred_target()?
            .filter(|t| t.monitor_path == target.monitor_path)
            .ok_or(HalError::Conflict)?;
        let mut packet = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
            header: header::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(
                DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
                current.path.targetInfo.adapterId,
                current.path.targetInfo.id,
            ),
            ..Default::default()
        };
        packet.Anonymous.value = u32::from(value);
        // Header is the first member of a correctly sized, typed request.
        win32(unsafe { DisplayConfigSetDeviceInfo(&packet.header) })?;
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(75));
            let active = preferred_target()?
                .filter(|t| t.monitor_path == target.monitor_path)
                .ok_or(HalError::Conflict)?;
            if read_hdr(&active)? == value {
                set_rate(active.gdi_name.as_ptr(), rate)?;
                if read_hdr(&active)? == value {
                    return Ok(());
                }
            }
        }
        Err(HalError::Backend("HDR readback did not match".into()))
    };
    if let Err(error) = apply(enabled) {
        apply(initial).map_err(|rollback| {
            HalError::Backend(format!("{error}; HDR rollback failed: {rollback}"))
        })?;
        return Err(error);
    }
    Ok(())
}

fn read_hdr(target: &Target) -> Result<bool, HalError> {
    let mut packet = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
        header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            target.path.targetInfo.adapterId,
            target.path.targetInfo.id,
        ),
        ..Default::default()
    };
    win32(unsafe { DisplayConfigGetDeviceInfo(&mut packet.header) })?;
    // The flags union exposes its full bitmask as a DWORD.
    hdr_state(unsafe { packet.Anonymous.value }).ok_or(HalError::Unsupported)
}

fn require_ac() -> Result<(), HalError> {
    if super::power::power_status()?.ACLineStatus == 1 {
        Ok(())
    } else {
        Err(HalError::RequiresAc)
    }
}

fn hdr_state(flags: u32) -> Option<bool> {
    (flags & 1 != 0 && flags & 8 == 0).then_some(flags & 2 != 0)
}

pub(super) fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, HalError> {
    for _ in 0..4 {
        let (mut paths, mut modes) = (0, 0);
        win32(
            unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) }
                as i32,
        )?;
        let mut path_array = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode_array = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        let result = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut paths,
                path_array.as_mut_ptr(),
                &mut modes,
                mode_array.as_mut_ptr(),
                null_mut(),
            )
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        win32(result as i32)?;
        path_array.truncate(paths as usize);
        return Ok(path_array);
    }
    Err(HalError::Conflict)
}

pub(super) fn adapter_interface(luid: LUID) -> Result<String, HalError> {
    let mut packet = DISPLAYCONFIG_ADAPTER_NAME {
        header: header::<DISPLAYCONFIG_ADAPTER_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME,
            luid,
            0,
        ),
        ..Default::default()
    };
    win32(unsafe { DisplayConfigGetDeviceInfo(&mut packet.header) })?;
    Ok(wide_text(&packet.adapterDevicePath))
}

fn preferred_target() -> Result<Option<Target>, HalError> {
    let mut internal = None;
    let mut primary = None;
    for path in active_paths()? {
        let mut monitor = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                path.targetInfo.adapterId,
                path.targetInfo.id,
            ),
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut monitor.header) } != 0 {
            continue;
        }
        let monitor_path = wide_text(&monitor.monitorDevicePath);
        let friendly_name = wide_text(&monitor.monitorFriendlyDeviceName);
        if !is_physical(monitor.outputTechnology, &monitor_path, &friendly_name) {
            continue;
        }
        let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
                DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                path.sourceInfo.adapterId,
                path.sourceInfo.id,
            ),
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut source.header) } != 0 {
            continue;
        }
        let target = Target {
            path,
            gdi_name: source.viewGdiDeviceName,
            monitor_path,
            friendly_name,
            internal: is_internal(monitor.outputTechnology),
        };
        if target.internal {
            if internal.is_some() {
                return Err(HalError::Conflict);
            }
            internal = Some(target);
        } else if is_primary(&target.gdi_name) {
            primary = Some(target);
        }
    }
    if let Some(target) = internal.or(primary) {
        return Ok(Some(target));
    }
    // A NULL GDI fallback is permitted only if Windows isn't offering an identified virtual primary.
    if let Some(device) =
        display_devices().find(|d| d.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0)
        && has_virtual_name(&wide_text(&device.DeviceString))
    {
        return Err(HalError::Unsupported);
    }
    Ok(None)
}

fn is_internal(technology: i32) -> bool {
    matches!(
        technology,
        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_LVDS
            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INTERNAL
    )
}

fn has_virtual_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["oray", "gameviewer", "indirect display", "virtual display"]
        .iter()
        .any(|needle| name.contains(needle))
}

fn is_physical(technology: i32, path: &str, name: &str) -> bool {
    technology != DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
        && path.to_ascii_uppercase().starts_with(r"\\?\DISPLAY#")
        && !has_virtual_name(path)
        && !has_virtual_name(name)
}

fn display_devices() -> impl Iterator<Item = DISPLAY_DEVICEW> {
    (0..).map_while(|index| {
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        (unsafe { EnumDisplayDevicesW(std::ptr::null(), index, &mut device, 0) } != 0)
            .then_some(device)
    })
}

fn is_primary(source: &[u16; 32]) -> bool {
    display_devices().any(|device| {
        device.DeviceName == *source && device.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0
    })
}

fn name_ptr(target: Option<&Target>) -> *const u16 {
    target.map_or(std::ptr::null(), |target| target.gdi_name.as_ptr())
}

fn set_rate(source: *const u16, hz: u32) -> Result<(), HalError> {
    let current = current_mode(source)?;
    if current.dmDisplayFrequency == hz {
        return Ok(());
    }
    let mut target = compatible_modes(source, &current)
        .find(|mode| mode.dmDisplayFrequency == hz)
        .ok_or(HalError::InvalidValue)?;
    target.dmFields = DM_DISPLAYFREQUENCY;
    for flags in [CDS_TEST, 0] {
        let status = unsafe {
            ChangeDisplaySettingsExW(source, &target, null_mut(), flags, std::ptr::null())
        };
        if status != DISP_CHANGE_SUCCESSFUL {
            return Err(HalError::Backend(format!(
                "refresh rate change failed ({status})"
            )));
        }
    }
    (current_mode(source)?.dmDisplayFrequency == hz)
        .then_some(())
        .ok_or_else(|| HalError::Backend("refresh rate readback did not match".into()))
}

fn current_mode(source: *const u16) -> Result<DEVMODEW, HalError> {
    mode(source, ENUM_CURRENT_SETTINGS)
        .filter(|mode| mode.dmDisplayFrequency > 1)
        .ok_or(HalError::Unsupported)
}

fn compatible_modes(source: *const u16, current: &DEVMODEW) -> impl Iterator<Item = DEVMODEW> + '_ {
    (0..)
        .map_while(move |index| mode(source, index))
        .filter(move |mode| {
            mode.dmPelsWidth == current.dmPelsWidth
                && mode.dmPelsHeight == current.dmPelsHeight
                && mode.dmBitsPerPel == current.dmBitsPerPel
                && mode.dmDisplayFrequency > 1
                && unsafe {
                    mode.Anonymous1.Anonymous2.dmDisplayOrientation
                        == current.Anonymous1.Anonymous2.dmDisplayOrientation
                        && mode.Anonymous2.dmDisplayFlags == current.Anonymous2.dmDisplayFlags
                }
        })
}

fn mode(source: *const u16, index: u32) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    (unsafe { EnumDisplaySettingsW(source, index, &mut mode) } != 0).then_some(mode)
}

fn header<T>(kind: i32, adapter: LUID, id: u32) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
    DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: kind,
        size: size_of::<T>() as u32,
        adapterId: adapter,
        id,
    }
}

fn win32(status: i32) -> Result<(), HalError> {
    if status == ERROR_SUCCESS as i32 {
        Ok(())
    } else {
        match status {
            5 => Err(HalError::AccessDenied),
            50 | 87 => Err(HalError::Unsupported),
            _ => Err(HalError::Backend(
                std::io::Error::from_raw_os_error(status).to_string(),
            )),
        }
    }
}

pub(super) fn wide_text(value: &[u16]) -> String {
    String::from_utf16_lossy(&value[..value.iter().position(|c| *c == 0).unwrap_or(value.len())])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hdr_requires_support_and_is_not_force_disabled() {
        assert_eq!(hdr_state(0), None);
        assert_eq!(hdr_state(1), Some(false));
        assert_eq!(hdr_state(3), Some(true));
        assert_eq!(hdr_state(11), None);
    }
    #[test]
    fn physical_internal_panel_is_distinct_from_virtual_screens() {
        let edp = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EMBEDDED;
        assert!(is_internal(edp));
        assert!(is_physical(edp, r"\\?\DISPLAY#CSO161B#PANEL", ""));
        assert!(!is_physical(edp, r"\\?\DISPLAY#ORAYIDDDRIVER#VIRTUAL", ""));
        assert!(!is_physical(
            edp,
            r"\\?\DISPLAY#SCREEN#VIRTUAL",
            "GameViewer"
        ));
        assert!(!is_physical(
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL,
            r"\\?\DISPLAY#SCREEN#VIRTUAL",
            ""
        ));
    }
}
