use super::{Entry, Id, MAX_ENTRIES, Record, State, backend, exact_binary};
use legion_common::HalError;
use serde::{Deserialize, Serialize};
use std::{
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        System::Registry::*,
    },
    w,
};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Ord, PartialOrd, Eq, PartialEq)]
pub(super) enum Scope {
    User,
    Machine,
    Machine32,
    UserFolder,
    CommonFolder,
}

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVAL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const APPROVAL32: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run32";
pub(super) const RELATIVE: &[&str] = &[
    r"Lenovo\LenovoNow\x86\LenovoNow.exe",
    r"Lenovo\LenovoNow\x86\LenovoNow.Task.exe",
    r"Lenovo\LegionZone\LZTray.exe",
    r"Lenovo\LegionZone\LZAgent.exe",
    r"Lenovo\Legion Space\LegionSpace.exe",
    r"Lenovo\VantageService\BGHelper.exe",
];
const LIMIT: u32 = 512 * 1024;

impl Scope {
    fn location(self, sid: &str, approval: bool) -> (HKEY, String) {
        match (self, approval) {
            (Self::User, false) => (HKEY_USERS, format!(r"{sid}\{RUN}")),
            (Self::User, true) => (HKEY_USERS, format!(r"{sid}\{APPROVAL}")),
            (Self::Machine, false) => (HKEY_LOCAL_MACHINE, RUN.into()),
            (Self::Machine, true) => (HKEY_LOCAL_MACHINE, APPROVAL.into()),
            (Self::Machine32, false) => (HKEY_LOCAL_MACHINE, RUN32.into()),
            (Self::Machine32, true) => (HKEY_LOCAL_MACHINE, APPROVAL32.into()),
            (Self::UserFolder, _) => (
                HKEY_USERS,
                format!(
                    r"{sid}\SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder"
                ),
            ),
            (Self::CommonFolder, _) => (
                HKEY_LOCAL_MACHINE,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\StartupFolder"
                    .into(),
            ),
        }
    }
}

pub(super) fn discover(sid: &str, roots: &[PathBuf; 2]) -> Result<Vec<Entry>, HalError> {
    let mut entries = Vec::new();
    for scope in [Scope::User, Scope::Machine, Scope::Machine32] {
        let (root, path) = scope.location(sid, false);
        let Some(key) = Key::open(root, &path)? else {
            continue;
        };
        let mut index = 0;
        loop {
            let mut name = vec![0u16; 16384];
            let mut len = name.len() as u32;
            let result = unsafe {
                RegEnumValueW(
                    key.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            match result {
                ERROR_NO_MORE_ITEMS => break,
                ERROR_SUCCESS => {}
                code => return Err(error(code)),
            }
            index += 1;
            let Ok(name) = String::from_utf16(&name[..len as usize]) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            let Some(signature) = command(&key, &name)? else {
                continue;
            };
            let Some(exe) = executable(&signature, roots) else {
                continue;
            };
            let state = State::Run(approval_value(sid, scope, &name)?);
            if state.enabled().is_some() {
                entries.push(Entry {
                    id: Id::Run { scope, name },
                    signature,
                    exe,
                    state,
                    task: None,
                });
            }
        }
    }
    Ok(entries)
}

fn executable(command: &str, roots: &[PathBuf; 2]) -> Option<PathBuf> {
    // Never execute or expand a command line. Require a literal path with an unambiguous
    // boundary; skip commands wrapped in cmd, powershell or any other launcher.
    let command = command.trim();
    let text = if let Some(quoted) = command.strip_prefix('"') {
        let (exe, rest) = quoted.split_once('"')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        exe
    } else {
        // Bare paths with spaces have ambiguous Windows execution semantics.
        command.split_whitespace().next()?
    };
    roots
        .iter()
        .flat_map(|root| RELATIVE.iter().map(move |relative| root.join(relative)))
        .find_map(|expected| exact_binary(Path::new(text), &expected))
}

fn command(key: &Key, name: &str) -> Result<Option<String>, HalError> {
    let Some((kind, bytes)) = key.get(name)? else {
        return Ok(None);
    };
    if !matches!(kind, REG_SZ | REG_EXPAND_SZ) || bytes.len() % 2 != 0 {
        return Ok(None);
    }
    let chars = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
        .collect::<Vec<_>>();
    let text = std::ffi::OsString::from_wide(&chars);
    Ok(text
        .into_string()
        .ok()
        .map(|text| text.trim_end_matches('\0').to_owned())
        .filter(|text| !text.contains('\0')))
}

pub(super) fn approval_value(
    sid: &str,
    scope: Scope,
    name: &str,
) -> Result<Option<Vec<u8>>, HalError> {
    let (root, path) = scope.location(sid, true);
    let Some(key) = Key::open(root, &path)? else {
        return Ok(None);
    };
    match key.get(name)? {
        Some((REG_BINARY, value)) => Ok(Some(value)),
        Some(_) => Ok(Some(vec![])), // An unrecognized value is not writable by us.
        None => Ok(None),
    }
}

pub(super) fn approved(value: &[u8]) -> Option<bool> {
    let [code, 0, 0, 0, _, _, _, _, _, _, _, _] = value else {
        return None;
    };
    match code {
        2 | 6 => Some(true),
        3 | 7 => Some(false),
        _ => None,
    }
}

pub(super) fn disabled_value() -> Vec<u8> {
    let ticks = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        / 100;
    let filetime = 116_444_736_000_000_000u64.saturating_add(ticks as u64);
    let mut value = 3u32.to_le_bytes().to_vec();
    value.extend_from_slice(&filetime.to_le_bytes());
    value
}

pub(super) fn replace_run(
    sid: &str,
    scope: Scope,
    name: &str,
    signature: &str,
    from: &Option<Vec<u8>>,
    to: &Option<Vec<u8>>,
) -> Result<(), HalError> {
    let current_signature = if matches!(scope, Scope::UserFolder | Scope::CommonFolder) {
        let roots = super::app_data::program_files().map_err(backend)?;
        super::shortcuts::identify(scope, name, &roots)?.map(|(signature, _)| signature)
    } else {
        let (root, path) = scope.location(sid, false);
        let key = Key::open(root, &path)?.ok_or(HalError::Conflict)?;
        command(&key, name)?
    };
    if current_signature.as_deref() != Some(signature) || &approval_value(sid, scope, name)? != from
    {
        return Err(HalError::Conflict);
    }
    let (root, path) = scope.location(sid, true);
    let key = Key::create(root, &path)?;
    match to {
        Some(value) => key.set(name, value)?,
        None => key.delete(name)?,
    }
    if &approval_value(sid, scope, name)? != to {
        return Err(HalError::Conflict);
    }
    Ok(())
}

const JOURNAL: &str = r"SOFTWARE\LegionRust\LenovoStartupPauseV1";

pub(super) fn load(name: &str) -> Result<Vec<Record>, HalError> {
    let Some(key) = Key::open(HKEY_LOCAL_MACHINE, JOURNAL)? else {
        return Ok(Vec::new());
    };
    let Some((REG_BINARY, bytes)) = key.get(name)? else {
        return Ok(Vec::new());
    };
    let journal: Vec<Record> =
        serde_json::from_slice(&bytes).map_err(|e| HalError::Backend(e.to_string()))?;
    if journal.len() > MAX_ENTRIES {
        return Err(HalError::Conflict);
    }
    Ok(journal)
}

pub(super) fn save<'a>(
    name: &str,
    records: impl Iterator<Item = &'a Record>,
) -> Result<(), HalError> {
    let key = Key::create(HKEY_LOCAL_MACHINE, JOURNAL)?;
    let journal: Vec<_> = records.collect();
    if journal.is_empty() {
        return key.delete(name);
    }
    let bytes = serde_json::to_vec(&journal).map_err(|e| HalError::Backend(e.to_string()))?;
    if bytes.len() > LIMIT as usize {
        return Err(HalError::Conflict);
    }
    key.set(name, &bytes)?;
    // Ensure a recovery record is durable before disabling an item.
    let status = unsafe { RegFlushKey(key.0) };
    if status != ERROR_SUCCESS {
        return Err(error(status));
    }
    Ok(())
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
impl Key {
    fn open(root: HKEY, path: &str) -> Result<Option<Self>, HalError> {
        let mut key = null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_WOW64_64KEY,
                &mut key,
            )
        };
        match status {
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            ERROR_SUCCESS => Ok(Some(Self(key))),
            code => Err(error(code)),
        }
    }
    fn create(root: HKEY, path: &str) -> Result<Self, HalError> {
        let mut key = null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                root,
                wide(path).as_ptr(),
                0,
                w!(""),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE | KEY_WOW64_64KEY,
                null(),
                &mut key,
                null_mut(),
            )
        };
        if status == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(error(status))
        }
    }
    fn get(&self, name: &str) -> Result<Option<(u32, Vec<u8>)>, HalError> {
        let name = wide(name);
        let mut size = 0;
        let mut kind = 0;
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut size,
            )
        };
        if code == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if code != ERROR_SUCCESS {
            return Err(error(code));
        }
        if size > LIMIT {
            return Err(HalError::Conflict);
        }
        let mut bytes = vec![0; size as usize];
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                bytes.as_mut_ptr(),
                &mut size,
            )
        };
        if code != ERROR_SUCCESS {
            return Err(error(code));
        }
        bytes.truncate(size as usize);
        Ok(Some((kind, bytes)))
    }
    fn set(&self, name: &str, bytes: &[u8]) -> Result<(), HalError> {
        let status = unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                REG_BINARY,
                bytes.as_ptr(),
                bytes.len() as u32,
            )
        };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(error(status))
        }
    }
    fn delete(&self, name: &str) -> Result<(), HalError> {
        let status = unsafe { RegDeleteValueW(self.0, wide(name).as_ptr()) };
        if matches!(status, ERROR_SUCCESS | ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(error(status))
        }
    }
}
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
fn error(code: u32) -> HalError {
    backend(io::Error::from_raw_os_error(code as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_startup_states_are_never_interpreted_as_enabled() {
        let mut value = disabled_value();
        assert_eq!(approved(&value), Some(false));
        value[0] = 2;
        assert_eq!(approved(&value), Some(true));
        value[0] = 1;
        assert_eq!(approved(&value), None);
        assert_eq!(approved(&value[..4]), None);
    }
}
