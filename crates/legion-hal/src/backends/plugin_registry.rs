//! Constrained read-only Windows registry primitives for host v3 plugins.
//!
//! Security guarantees:
//! 1. Only `HKCU\Software\<subkey>` and `HKLM\Software\<subkey>` paths are permitted.
//! 2. Sensitive subtrees (autoruns, policies, credentials, certificates, browsers,
//!    password managers, COM/Classes, Winlogon, IFEO, Defender) are hard-denied.
//! 3. `HKCU` queries execute under `interactive_user::as_user` via `RegOpenCurrentUser`.
//! 4. Only explicitly named `REG_SZ` / `REG_EXPAND_SZ` values are returned.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    os::windows::ffi::OsStrExt,
    ptr::{null, null_mut},
};

pub use legion_common::plugin_discovery::{
    MAX_HINT_PATH_LEN, MAX_HINT_VALUE_LEN, MAX_HINT_VALUES, validate_registry_hint,
};
use legion_common::plugin_discovery::{RegistryHint, RegistryHive, RegistrySubkey, RegistryWow64};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, RRF_RT_REG_EXPAND_SZ,
        RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenCurrentUser, RegOpenKeyExW,
    },
};

use super::interactive_user;

pub const MAX_ENUM_SUBKEYS: u32 = 256;
const MAX_STRING_BYTES: u32 = 8 * 1024;

/// Reads explicitly declared string values from a single validated registry key.
pub fn read_values(hint: &RegistryHint) -> io::Result<BTreeMap<String, String>> {
    validate_registry_hint(hint)
        .map_err(|msg| io::Error::new(io::ErrorKind::PermissionDenied, msg))?;
    if hint.enumerate_subkeys {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "registry hint is declared for subkey enumeration, not direct value read",
        ));
    }
    let path = hint.normalized_path();
    let values = hint.values.clone();
    let wow64 = hint.wow64;
    match hint.hive {
        RegistryHive::Hkcu => {
            interactive_user::as_user(|| read_values_hkcu(&path, &values, wow64))?
        }
        RegistryHive::Hklm => read_values_hklm(&path, &values, wow64),
    }
}

/// Enumerates direct child subkeys of a validated registry key and reads declared string values.
pub fn enum_subkeys(hint: &RegistryHint) -> io::Result<Vec<RegistrySubkey>> {
    validate_registry_hint(hint)
        .map_err(|msg| io::Error::new(io::ErrorKind::PermissionDenied, msg))?;
    if !hint.enumerate_subkeys {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "registry hint is not declared for subkey enumeration",
        ));
    }
    let path = hint.normalized_path();
    let values = hint.values.clone();
    let wow64 = hint.wow64;
    match hint.hive {
        RegistryHive::Hkcu => {
            interactive_user::as_user(|| enum_subkeys_hkcu(&path, &values, wow64))?
        }
        RegistryHive::Hklm => enum_subkeys_hklm(&path, &values, wow64),
    }
}

fn read_values_hkcu(
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<BTreeMap<String, String>> {
    let user = open_current_user()?;
    read_values_from_root(user.0, path, values, wow64)
}

fn read_values_hklm(
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<BTreeMap<String, String>> {
    read_values_from_root(HKEY_LOCAL_MACHINE, path, values, wow64)
}

fn enum_subkeys_hkcu(
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<Vec<RegistrySubkey>> {
    let user = open_current_user()?;
    enum_subkeys_from_root(user.0, path, values, wow64)
}

fn enum_subkeys_hklm(
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<Vec<RegistrySubkey>> {
    enum_subkeys_from_root(HKEY_LOCAL_MACHINE, path, values, wow64)
}

fn read_values_from_root(
    root: HKEY,
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<BTreeMap<String, String>> {
    let wide_path = to_wide(path);
    let mut out = BTreeMap::new();
    for view in wow64_views(wow64) {
        let Some(key) = Key::open(root, wide_path.as_ptr(), KEY_READ | view)? else {
            continue;
        };
        for name in values {
            if out.contains_key(name) {
                continue;
            }
            let wide_name = to_wide(name);
            if let Some(value) = key.read_string(wide_name.as_ptr()) {
                out.insert(name.clone(), value);
            }
        }
    }
    Ok(out)
}

fn enum_subkeys_from_root(
    root: HKEY,
    path: &str,
    values: &[String],
    wow64: RegistryWow64,
) -> io::Result<Vec<RegistrySubkey>> {
    let wide_path = to_wide(path);
    let mut subkeys: BTreeMap<String, RegistrySubkey> = BTreeMap::new();
    for view in wow64_views(wow64) {
        let Some(parent) = Key::open(root, wide_path.as_ptr(), KEY_READ | view)? else {
            continue;
        };
        for index in 0..MAX_ENUM_SUBKEYS {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = unsafe {
                RegEnumKeyExW(
                    parent.0,
                    index,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            status(rc)?;
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            if name.is_empty() {
                continue;
            }
            let Some(child) = Key::open(parent.0, name_buf.as_ptr(), KEY_READ | view)? else {
                continue;
            };
            let entry =
                subkeys
                    .entry(name.to_ascii_lowercase())
                    .or_insert_with(|| RegistrySubkey {
                        name,
                        values: BTreeMap::new(),
                    });
            for value_name in values {
                if entry.values.contains_key(value_name) {
                    continue;
                }
                let wide_val = to_wide(value_name);
                if let Some(val) = child.read_string(wide_val.as_ptr()) {
                    entry.values.insert(value_name.clone(), val);
                }
            }
        }
    }
    Ok(subkeys
        .into_values()
        .filter(|entry| !entry.values.is_empty())
        .collect())
}

fn wow64_views(wow64: RegistryWow64) -> &'static [u32] {
    match wow64 {
        RegistryWow64::Default => &[0],
        RegistryWow64::View32 => &[KEY_WOW64_32KEY],
        RegistryWow64::View64 => &[KEY_WOW64_64KEY],
        RegistryWow64::Both => &[KEY_WOW64_64KEY, KEY_WOW64_32KEY],
    }
}

fn open_current_user() -> io::Result<Key> {
    let mut raw = null_mut();
    status(unsafe { RegOpenCurrentUser(KEY_READ, &mut raw) })?;
    Ok(Key(raw))
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

impl Key {
    fn open(root: HKEY, subkey: *const u16, access: u32) -> io::Result<Option<Self>> {
        let mut handle = null_mut();
        let rc = unsafe { RegOpenKeyExW(root, subkey, 0, access, &mut handle) };
        if matches!(rc, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
            return Ok(None);
        }
        status(rc)?;
        Ok(Some(Self(handle)))
    }

    fn read_string(&self, value: *const u16) -> Option<String> {
        let mut bytes = 0u32;
        let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
        status(unsafe {
            RegGetValueW(
                self.0,
                null(),
                value,
                flags,
                null_mut(),
                null_mut(),
                &mut bytes,
            )
        })
        .ok()?;
        if !(2..=MAX_STRING_BYTES).contains(&bytes) {
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        status(unsafe {
            RegGetValueW(
                self.0,
                null(),
                value,
                flags,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        })
        .ok()?;
        let len = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

fn to_wide(value: &str) -> Vec<u16> {
    OsStr::new(value)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn status(rc: u32) -> io::Result<()> {
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hint(hive: RegistryHive, path: &str, values: &[&str]) -> RegistryHint {
        RegistryHint {
            hive,
            path: path.into(),
            values: values.iter().map(|v| (*v).into()).collect(),
            wow64: RegistryWow64::Default,
            enumerate_subkeys: false,
        }
    }

    #[test]
    fn allows_standard_game_launcher_and_vendor_keys() {
        for valid in [
            hint(RegistryHive::Hkcu, r"Software\Valve\Steam", &["SteamPath"]),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\WOW6432Node\Valve\Steam",
                &["InstallPath"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\Ubisoft\Launcher\Installs",
                &["InstallDir", "Executable"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\WOW6432Node\GOG.com\Games",
                &["path", "exe", "gameName"],
            ),
        ] {
            validate_registry_hint(&valid).unwrap_or_else(|err| panic!("{valid:?}: {err}"));
        }
    }

    #[test]
    fn rejects_sensitive_and_out_of_scope_registry_paths() {
        for denied in [
            hint(
                RegistryHive::Hklm,
                r"SYSTEM\CurrentControlSet\Services",
                &["ImagePath"],
            ),
            hint(RegistryHive::Hklm, r"SAM\Domains\Account", &["F"]),
            hint(RegistryHive::Hkcu, r"Software", &["Anything"]),
            hint(RegistryHive::Hklm, r"SOFTWARE\WOW6432Node", &["Anything"]),
            hint(
                RegistryHive::Hkcu,
                r"Software\Microsoft\Windows\CurrentVersion\Run",
                &["Evil"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\RunOnce",
                &["Evil"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon",
                &["Shell"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\game.exe",
                &["Debugger"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
                &["DisableTaskMgr"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\Classes\exefile\shell\open\command",
                &["Default"],
            ),
            hint(
                RegistryHive::Hklm,
                r"SOFTWARE\Microsoft\Cryptography",
                &["MachineGuid"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\Microsoft\SystemCertificates\My",
                &["Blob"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\Google\Chrome\BLBeacon",
                &["version"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\SimonTatham\PuTTY\Sessions",
                &["HostName"],
            ),
            hint(
                RegistryHive::Hkcu,
                r"Software\Valve\..\Microsoft\Windows\CurrentVersion\Run",
                &["X"],
            ),
            hint(RegistryHive::Hkcu, r"Software\Valve\Steam", &[]),
        ] {
            assert!(
                validate_registry_hint(&denied).is_err(),
                "expected rejection for {denied:?}"
            );
        }
    }
}
