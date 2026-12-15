use std::ptr::null;

use legion_common::{DisplayState, HalError};
use windows_sys::Win32::Graphics::Gdi::{
    CDS_TEST, ChangeDisplaySettingsW, DEVMODEW, DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY,
    ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW,
};

pub fn status() -> Result<DisplayState, HalError> {
    let current = current_mode()?;
    let mut rates_hz: Vec<_> = compatible_modes(&current)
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
    let current = current_mode()?;
    if current.dmDisplayFrequency == hz {
        return Ok(());
    }
    let mut target = compatible_modes(&current)
        .find(|mode| mode.dmDisplayFrequency == hz)
        .ok_or(HalError::InvalidValue)?;
    target.dmFields = DM_DISPLAYFREQUENCY;
    // The driver supplies this frequency for the active primary display and layout.
    let supported = unsafe { ChangeDisplaySettingsW(&target, CDS_TEST) };
    if supported != DISP_CHANGE_SUCCESSFUL {
        return Err(HalError::Backend(format!(
            "refresh rate test failed ({supported})"
        )));
    }
    let changed = unsafe { ChangeDisplaySettingsW(&target, 0) };
    if changed != DISP_CHANGE_SUCCESSFUL {
        return Err(HalError::Backend(format!(
            "refresh rate change failed ({changed})"
        )));
    }
    if current_mode()?.dmDisplayFrequency != hz {
        return Err(HalError::Backend(
            "refresh rate readback did not match".into(),
        ));
    }
    Ok(())
}

fn current_mode() -> Result<DEVMODEW, HalError> {
    mode(ENUM_CURRENT_SETTINGS)
        .filter(|mode| mode.dmDisplayFrequency > 1)
        .ok_or(HalError::Unsupported)
}

fn compatible_modes(current: &DEVMODEW) -> impl Iterator<Item = DEVMODEW> + '_ {
    (0..).map_while(mode).filter(move |mode| {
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

fn mode(index: u32) -> Option<DEVMODEW> {
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // A null device name selects the current primary display. The buffer contains DEVMODEW.
    (unsafe { EnumDisplaySettingsW(null(), index, &mut mode) } != 0).then_some(mode)
}
