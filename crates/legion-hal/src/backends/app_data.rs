use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GENERIC_ALL, GENERIC_WRITE,
        },
        Security::Authorization::SE_REGISTRY_KEY,
        Storage::FileSystem::{
            DELETE, GetDriveTypeW, GetVolumeInformationW, QueryDosDeviceW, READ_CONTROL, WRITE_DAC,
            WRITE_OWNER,
        },
        System::{
            Com::CoTaskMemFree,
            Registry::{
                HKEY, HKEY_LOCAL_MACHINE, KEY_CREATE_SUB_KEY, KEY_QUERY_VALUE, KEY_SET_VALUE,
                KEY_WOW64_64KEY, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
            },
            SystemServices::FILE_PERSISTENT_ACLS,
            WindowsProgramming::DRIVE_FIXED,
        },
        UI::Shell::{
            FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
            FOLDERID_ProgramFilesX86, FOLDERID_Public, FOLDERID_RoamingAppData,
            SHGetKnownFolderPath,
        },
    },
    w,
};

pub fn product_data() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_LocalAppData)?.join("LegionRust"))
}

pub fn machine_data() -> io::Result<PathBuf> {
    Ok(program_data()?.join("LegionRust"))
}

pub fn program_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_ProgramData)
}

pub fn local_app_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

pub fn roaming_app_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_RoamingAppData)
}

pub fn public_data() -> io::Result<PathBuf> {
    known_folder(&FOLDERID_Public)
}

pub fn install_agent() -> io::Result<PathBuf> {
    let directory = match existing_install_dir()? {
        Some(path) => path,
        None => default_install_dir()?,
    };
    Ok(directory.join("LegionAgent.exe"))
}

pub fn default_install_dir() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?.join("LegionRust"))
}

/// A machine-wide, 64-bit registry value written by Setup. The old Inno
/// uninstall entry is recognized only at the original fixed install path.
pub fn existing_install_dir() -> io::Result<Option<PathBuf>> {
    // Even a preexisting parent key must not allow an ordinary user to create or replace the installation value.
    let _parent = protected_registry_key(r"SOFTWARE\LegionRust")?;
    if let Some(path) = machine_registry_path(r"SOFTWARE\LegionRust\Installation", w!("Path"))? {
        return Ok(Some(path));
    }
    let legacy = machine_registry_path(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{9a594707-a53b-4cf9-8f8d-e76e5d018ccc}_is1",
        w!("InstallLocation"),
    )?;
    if let Some(path) = legacy {
        if !same_install_dir(&path, &default_install_dir()?) {
            return Err(io::Error::other("unexpected legacy installation path"));
        }
        return Ok(Some(path));
    }
    Ok(None)
}

struct RegistryKey(HKEY);
impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn protected_registry_key(path: &str) -> io::Result<Option<RegistryKey>> {
    let wide: Vec<_> = path.encode_utf16().chain([0]).collect();
    let mut handle = null_mut();
    let result = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide.as_ptr(),
            0,
            KEY_QUERY_VALUE | READ_CONTROL | KEY_WOW64_64KEY,
            &mut handle,
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(None),
        ERROR_SUCCESS => {}
        code => return Err(io::Error::from_raw_os_error(code as i32)),
    }
    let key = RegistryKey(handle);
    super::autostart::verify_protected_acl(
        handle.cast(),
        SE_REGISTRY_KEY,
        KEY_SET_VALUE
            | KEY_CREATE_SUB_KEY
            | DELETE
            | WRITE_DAC
            | WRITE_OWNER
            | GENERIC_ALL
            | GENERIC_WRITE,
        path,
    )?;
    Ok(Some(key))
}

fn machine_registry_path(key: &str, value: *const u16) -> io::Result<Option<PathBuf>> {
    let Some(key) = protected_registry_key(key)? else {
        return Ok(None);
    };
    let mut data = vec![0u16; 32768];
    let mut bytes = (data.len() * size_of::<u16>()) as u32;
    let result = unsafe {
        RegGetValueW(
            key.0,
            std::ptr::null(),
            value,
            RRF_RT_REG_SZ,
            null_mut(),
            data.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => return Ok(None),
        ERROR_SUCCESS => {}
        code => return Err(io::Error::from_raw_os_error(code as i32)),
    }
    let value = data
        .get(..bytes as usize / 2)
        .and_then(|data| data.strip_suffix(&[0]))
        .ok_or_else(|| io::Error::other("invalid installation registry value"))?;
    let value = String::from_utf16(value).map_err(io::Error::other)?;
    parse_install_dir(&value).map(Some)
}

pub fn same_install_dir(first: &Path, second: &Path) -> bool {
    first.as_os_str().eq_ignore_ascii_case(second.as_os_str())
}

/// Accept ordinary absolute drive paths only. Exclude Win32 aliases, alternate
/// streams and components which Windows silently normalizes.
pub fn parse_install_dir(value: &str) -> io::Result<PathBuf> {
    let value = value.trim_end_matches('\\');
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid local installation path",
        )
    };
    let bytes = value.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || &bytes[1..3] != b":\\" {
        return Err(invalid());
    }
    for component in value[3..].split('\\') {
        if component.is_empty()
            || component.ends_with(['.', ' '])
            || component
                .chars()
                .any(|c| c.is_control() || "/:<>\"|?*".contains(c))
        {
            return Err(invalid());
        }
        let name = component
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        if matches!(
            name.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        }) {
            return Err(invalid());
        }
    }
    Ok(PathBuf::from(value))
}

/// Reject network, removable, substituted drives and volumes without ACLs.
pub fn require_fixed_install_volume(path: &Path) -> io::Result<()> {
    use super::interactive_user::wide;
    let root = path
        .ancestors()
        .last()
        .ok_or_else(|| io::Error::other("missing drive root"))?;
    let root = wide(root.as_os_str());
    if root.len() != 4 || root[1..] != [b':' as u16, b'\\' as u16, 0] {
        return Err(io::Error::other("missing local drive root"));
    }
    let drive = [root[0], root[1], 0];
    let mut device = [0u16; 512];
    let mut flags = 0;
    let valid = unsafe {
        GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED
            && QueryDosDeviceW(drive.as_ptr(), device.as_mut_ptr(), device.len() as u32) != 0
            && GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            ) != 0
    };
    let target = String::from_utf16_lossy(
        &device[..device.iter().position(|c| *c == 0).unwrap_or(device.len())],
    );
    if !valid || !target.starts_with(r"\Device\HarddiskVolume") || flags & FILE_PERSISTENT_ACLS == 0
    {
        return Err(io::Error::other(
            "installation requires a fixed local drive with Windows ACL support",
        ));
    }
    Ok(())
}

pub(super) fn program_files() -> io::Result<[PathBuf; 2]> {
    Ok([
        known_folder(&FOLDERID_ProgramFiles)?,
        known_folder(&FOLDERID_ProgramFilesX86)?,
    ])
}

pub(super) fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    let mut path = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut path) };
    if hr < 0 || path.is_null() {
        return Err(io::Error::other(format!(
            "Windows known folder unavailable ({hr:#x})"
        )));
    }
    let len = (0..).take_while(|i| unsafe { *path.add(*i) != 0 }).count();
    let base = PathBuf::from(OsString::from_wide(unsafe {
        std::slice::from_raw_parts(path, len)
    }));
    unsafe {
        CoTaskMemFree(path.cast());
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_absolute_install_directories() {
        for valid in [
            r"C:\Program Files\LegionRust",
            r"D:\软件\Legion Rust",
            r"E:\LegionRust\",
        ] {
            assert!(parse_install_dir(valid).is_ok(), "{valid}");
        }
        for invalid in [
            r"C:\",
            r"C:LegionRust",
            r"LegionRust",
            r"\\server\share\LegionRust",
            r"\\?\C:\LegionRust",
            r"C:\a\..\LegionRust",
            r"C:\a\.\LegionRust",
            r"C:\a\\LegionRust",
            r"C:\a \LegionRust",
            r"C:\LegionRust:stream",
            r"C:\CON.txt",
            r"C:\LPT¹",
            r"C:/LegionRust",
        ] {
            assert!(parse_install_dir(invalid).is_err(), "{invalid}");
        }
    }
}
