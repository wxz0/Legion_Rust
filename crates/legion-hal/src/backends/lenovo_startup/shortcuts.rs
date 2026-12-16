// Only the named, classic Lenovo shortcuts below are inspected. We do not resolve
// shortcut targets (which can invoke extra Shell behavior) or edit/remove shortcuts.
use super::{
    Entry, Id, State, app_data, exact_binary, interactive_user,
    registry::{self, Scope},
};
use legion_common::HalError;
use std::{
    fs,
    io::Read,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ},
        UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
    },
    core::{Interface, PCWSTR},
};
use windows_sys::Win32::UI::Shell::{FOLDERID_CommonStartup, FOLDERID_Startup};

const NAMES: &[&str] = &[
    "Lenovo Now.lnk",
    "LenovoNow.lnk",
    "Lenovo Vantage.lnk",
    "Legion Zone.lnk",
    "Legion Space.lnk",
    "LZTray.lnk",
    "LZAgent.lnk",
];
const MAX_LINK: u64 = 12 * 1024;

pub(super) fn discover(sid: &str, roots: &[PathBuf; 2]) -> Result<Vec<Entry>, HalError> {
    let mut entries = Vec::new();
    for scope in [Scope::UserFolder, Scope::CommonFolder] {
        for &name in NAMES {
            if let Some((signature, exe)) = identify(scope, name, roots)? {
                let state = State::Run(registry::approval_value(sid, scope, name)?);
                if state.enabled().is_some() {
                    entries.push(Entry {
                        id: Id::Run {
                            scope,
                            name: name.into(),
                        },
                        signature,
                        exe,
                        state,
                        task: None,
                    });
                }
            }
        }
    }
    Ok(entries)
}

pub(super) fn identify(
    scope: Scope,
    name: &str,
    roots: &[PathBuf; 2],
) -> Result<Option<(String, PathBuf)>, HalError> {
    if !NAMES.contains(&name) {
        return Ok(None);
    }
    let id = match scope {
        Scope::UserFolder => &FOLDERID_Startup,
        Scope::CommonFolder => &FOLDERID_CommonStartup,
        _ => return Ok(None),
    };
    let folder = app_data::known_folder(id).map_err(super::backend)?;
    if folder.as_os_str().to_string_lossy().starts_with(r"\\") {
        return Ok(None);
    }
    let path = folder.join(name);
    // Don't parse user-writable shortcuts while impersonating an elevated identity.
    if !path.is_file() {
        return Ok(None);
    }
    interactive_user::as_user(move || inspect(&path, roots)).map_err(super::backend)
}

fn inspect(path: &Path, roots: &[PathBuf; 2]) -> Option<(String, PathBuf)> {
    if path.symlink_metadata().ok()?.file_attributes() & 0x400 != 0 {
        return None;
    }
    let before = read_file(path)?;
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut target = [0u16; 1024];
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let storage: IPersistFile = link.cast().ok()?;
        storage.Load(PCWSTR(name.as_ptr()), STGM_READ).ok()?;
        link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
    }
    if before != read_file(path)? {
        return None;
    }
    let target = String::from_utf16(&target[..target.iter().position(|&ch| ch == 0)?]).ok()?;
    let exe = roots
        .iter()
        .flat_map(|root| {
            registry::RELATIVE
                .iter()
                .map(move |relative| root.join(relative))
        })
        .find_map(|expected| exact_binary(Path::new(&target), &expected))?;
    use std::fmt::Write;
    let mut signature = String::with_capacity(2 * before.len());
    for byte in before {
        write!(signature, "{byte:02x}").ok()?;
    }
    Some((signature, exe))
}

fn read_file(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_LINK + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_LINK).then_some(bytes)
}
