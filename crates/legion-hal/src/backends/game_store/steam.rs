//! Whitelisted Steam installation registry values for the game discovery host.

use std::{io, ptr::null_mut};
use windows_sys::{
    Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ, RegOpenCurrentUser},
    w,
};

use super::{Key, status};

/// Call under the interactive user's token. Only the Valve installation keys are read.
pub fn steam_roots() -> io::Result<Vec<String>> {
    let mut raw = null_mut();
    status(unsafe { RegOpenCurrentUser(KEY_READ, &mut raw) })?;
    let user = Key(raw);
    let machine = Key(HKEY_LOCAL_MACHINE);
    Ok([
        user.open(w!("Software\\Valve\\Steam"))
            .ok()
            .flatten()
            .and_then(|key| key.string(w!("SteamPath"))),
        machine
            .open(w!("Software\\WOW6432Node\\Valve\\Steam"))
            .ok()
            .flatten()
            .and_then(|key| key.string(w!("InstallPath"))),
        machine
            .open(w!("Software\\Valve\\Steam"))
            .ok()
            .flatten()
            .and_then(|key| key.string(w!("InstallPath"))),
    ]
    .into_iter()
    .flatten()
    .collect())
}
