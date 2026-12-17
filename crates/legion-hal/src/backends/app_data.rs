use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf, ptr::null_mut};
use windows_sys::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX86, SHGetKnownFolderPath,
    },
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

pub fn install_agent() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFiles)?
        .join("LegionRust")
        .join("LegionAgent.exe"))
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
