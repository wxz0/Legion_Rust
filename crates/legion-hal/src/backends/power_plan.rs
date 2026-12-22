//! Windows power plans (schemes). Plans are system-wide, so the elevated Agent can read and
//! select them directly.
use std::ptr::{null, null_mut};

use legion_common::HalError;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, LocalFree},
        System::Power::{PowerGetActiveScheme, PowerReadFriendlyName, PowerSetActiveScheme},
    },
    core::GUID,
};

fn parse(text: &str) -> Option<GUID> {
    let hex: String = text.chars().filter(|ch| *ch != '-').collect();
    if hex.len() != 32 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)
}

fn format(guid: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7],
    )
}

/// GUID of the active plan, lower case with dashes.
pub fn active() -> Option<String> {
    let mut guid = null_mut();
    // The API allocates the GUID; it is released with LocalFree.
    if unsafe { PowerGetActiveScheme(null_mut(), &mut guid) } != ERROR_SUCCESS || guid.is_null() {
        return None;
    }
    let text = format(unsafe { &*guid });
    unsafe {
        LocalFree(guid.cast());
    }
    Some(text)
}

/// Whether a plan with this GUID is installed.
pub fn exists(text: &str) -> bool {
    let Some(guid) = parse(text) else {
        return false;
    };
    let mut size = 0u32;
    // A size-only query succeeds exactly when the scheme exists.
    let status =
        unsafe { PowerReadFriendlyName(null_mut(), &guid, null(), null(), null_mut(), &mut size) };
    status == ERROR_SUCCESS
}

pub fn set_active(text: &str) -> Result<(), HalError> {
    let guid = parse(text).ok_or(HalError::InvalidValue)?;
    if !exists(text) {
        return Err(HalError::Unsupported);
    }
    let status = unsafe { PowerSetActiveScheme(null_mut(), &guid) };
    if status != ERROR_SUCCESS {
        return Err(HalError::Backend(format!(
            "PowerSetActiveScheme failed: {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_text_round_trips() {
        let text = "52521609-efc9-4268-b9ba-67dea73f18b2";
        assert_eq!(format(&parse(text).unwrap()), text);
        assert_eq!(
            format(&parse("52521609-EFC9-4268-B9BA-67DEA73F18B2").unwrap()),
            text
        );
        assert!(parse("not-a-guid").is_none());
    }

    #[test]
    fn the_active_plan_is_readable_and_installed() {
        // Read-only: every Windows session has an active plan.
        let active = active().expect("active power plan");
        assert!(exists(&active));
        assert!(!exists("00000000-0000-0000-0000-000000000001"));
    }
}
