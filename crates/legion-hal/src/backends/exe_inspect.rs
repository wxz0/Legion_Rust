//! Read-only executable signals for game discovery.
use std::{
    collections::hash_map::Entry,
    fs::{self, File, OpenOptions},
    io,
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};

use legion_common::plugin_discovery::{
    is_known_non_game_executable, is_launcher_executable, is_non_launcher_auxiliary_executable,
    is_uninstaller,
};
use windows_sys::Win32::{
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW, GetFileInformationByHandle,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE},
};

use super::game_store;

mod pe;

const MAX_NEARBY_ENTRIES: usize = 256;
const MAX_PATH_BYTES: usize = 4096;
const MAX_ANCESTORS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PeSubsystem {
    WindowsGui,
    WindowsConsole,
    Other(u16),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrivePolicy {
    FixedOnly,
    FixedOrRemovable,
}

impl DrivePolicy {
    fn allows(self, drive_type: u32) -> bool {
        drive_type == DRIVE_FIXED
            || (self == Self::FixedOrRemovable && drive_type == DRIVE_REMOVABLE)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExecutableProfile {
    /// Absent when the file has no supported, complete PE header.
    pub subsystem: Option<PeSubsystem>,
    /// Normalized DLL names from the standard PE import directory.
    pub imports: Vec<String>,
    pub has_game_engine: bool,
    pub has_game_engine_or_middleware: bool,
    pub has_desktop_framework: bool,
    pub uninstaller: bool,
    pub launcher: bool,
    pub auxiliary: bool,
    pub known_non_game: bool,
    pub(super) display_name: Option<String>,
}

impl ExecutableProfile {
    pub fn is_console(&self) -> bool {
        self.subsystem == Some(PeSubsystem::WindowsConsole)
    }

    pub fn excludes_game_discovery(&self) -> bool {
        self.known_non_game || self.uninstaller || self.auxiliary || self.is_console()
    }
}

/// Inspect a regular local executable outside the Windows directory.
/// The caller must check directory grants and impersonate the interactive user when elevated.
pub fn inspect(path: &Path, drives: DrivePolicy) -> io::Result<ExecutableProfile> {
    let path = path.to_str().ok_or_else(invalid_path)?;
    let windows = game_store::windows_directory()?;
    let canonical_windows = game_store::canonical_windows_directory(&windows)?;
    let mut exe = OpenedExecutable::open(path, &windows, &canonical_windows, drives)?;
    let len = exe.file.metadata()?.len();
    Ok(exe.profile(len))
}

pub(super) struct OpenedExecutable {
    path: PathBuf,
    pub(super) real_path: PathBuf,
    file: File,
    _parents: Vec<File>,
}

pub(super) struct CachedProfile {
    stamp: ImageStamp,
    pub(super) profile: ExecutableProfile,
}

#[derive(Eq, PartialEq)]
struct ImageStamp {
    volume: u32,
    index: [u32; 2],
    len: u64,
    last_write: [u32; 2],
}

impl OpenedExecutable {
    pub(super) fn open(
        path: &str,
        windows: &str,
        canonical_windows: &str,
        drives: DrivePolicy,
    ) -> io::Result<Self> {
        if path.len() > MAX_PATH_BYTES {
            return Err(invalid_path());
        }
        let normalized = game_store::eligible_path(path, windows).ok_or_else(invalid_path)?;
        let drive: Vec<_> = normalized[..3].encode_utf16().chain([0]).collect();
        if !drives.allows(unsafe { GetDriveTypeW(drive.as_ptr()) }) {
            return Err(invalid_path());
        }
        let path = PathBuf::from(normalized);
        let mut parents: Vec<_> = path
            .ancestors()
            .skip(1)
            .filter(|path| path.has_root())
            .take(MAX_ANCESTORS + 1)
            .collect();
        if parents.len() > MAX_ANCESTORS {
            return Err(invalid_path());
        }
        parents.reverse();
        // Keep parent handles open without delete sharing while using path-based APIs.
        let parents = parents
            .into_iter()
            .map(|parent| open_component(parent, true))
            .collect::<io::Result<Vec<_>>>()?;
        let file = open_component(&path, false)?;
        let real_path = fs::canonicalize(&path)?;
        if game_store::eligible_path(&real_path.to_string_lossy(), canonical_windows).is_none() {
            return Err(invalid_path());
        }
        Ok(Self {
            path,
            real_path,
            file,
            _parents: parents,
        })
    }

    pub(super) fn cached_profile<'a>(
        &mut self,
        slot: Entry<'a, String, CachedProfile>,
    ) -> io::Result<&'a ExecutableProfile> {
        let stamp = self.stamp()?;
        let entry = match slot {
            Entry::Occupied(slot) => {
                let entry = slot.into_mut();
                if entry.stamp == stamp {
                    // Companion files can change independently of the EXE.
                    if !entry.profile.excludes_game_discovery() {
                        self.refresh_signals(&mut entry.profile);
                    }
                } else {
                    *entry = CachedProfile {
                        profile: self.profile(stamp.len),
                        stamp,
                    };
                }
                entry
            }
            Entry::Vacant(slot) => slot.insert(CachedProfile {
                profile: self.profile(stamp.len),
                stamp,
            }),
        };
        Ok(&entry.profile)
    }

    fn stamp(&self) -> io::Result<ImageStamp> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(self.file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ImageStamp {
            volume: info.dwVolumeSerialNumber,
            index: [info.nFileIndexHigh, info.nFileIndexLow],
            len: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
            last_write: [
                info.ftLastWriteTime.dwHighDateTime,
                info.ftLastWriteTime.dwLowDateTime,
            ],
        })
    }

    fn profile(&mut self, len: u64) -> ExecutableProfile {
        let image = pe::inspect(&mut self.file, len).ok();
        let details = game_store::read_exe_details(&self.path).unwrap_or_default();
        let name = self.path.to_str().unwrap_or_default();
        let mut profile = ExecutableProfile {
            subsystem: image.as_ref().map(|image| image.subsystem),
            imports: image.map_or_else(Vec::new, |image| image.imports),
            known_non_game: is_known_non_game_executable(name) || details.known_non_game,
            auxiliary: is_non_launcher_auxiliary_executable(name) || details.auxiliary,
            uninstaller: is_uninstaller(name.rsplit('\\').next().unwrap_or(name))
                || details.uninstaller,
            launcher: is_launcher_executable(name) || details.launcher,
            display_name: details.display_name,
            ..ExecutableProfile::default()
        };
        self.refresh_signals(&mut profile);
        profile
    }

    fn refresh_signals(&self, profile: &mut ExecutableProfile) {
        let mut signals = FileSignals::default();
        for name in &profile.imports {
            signals.observe(name);
        }
        let name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        signals.observe(&name);
        signals.engine |= name.ends_with("-win64-shipping.exe");
        if !profile.excludes_game_discovery()
            && let Some(parent) = self.path.parent()
        {
            let stem = self
                .path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            signals.inspect_nearby(parent, stem);
        }
        profile.has_game_engine = signals.engine || (signals.source_tier && signals.source_runtime);
        profile.has_game_engine_or_middleware = profile.has_game_engine || signals.middleware;
        profile.has_desktop_framework = signals.desktop;
    }
}

fn open_component(path: &Path, directory: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    if directory {
        options.access_mode(FILE_READ_ATTRIBUTES);
    } else {
        options.read(true);
    }
    let file = options
        .share_mode(FILE_SHARE_READ | if directory { FILE_SHARE_WRITE } else { 0 })
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || if directory {
            !metadata.is_dir()
        } else {
            !metadata.is_file()
        }
    {
        return Err(invalid_path());
    }
    Ok(file)
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected a regular executable on an allowed local drive",
    )
}

#[derive(Default)]
struct FileSignals {
    engine: bool,
    middleware: bool,
    desktop: bool,
    source_tier: bool,
    source_runtime: bool,
}

#[derive(Default)]
struct DirectoryLayout {
    engine: bool,
    binaries: bool,
    content: bool,
}

const BINARY_DIRECTORIES: &[&str] = &[
    "bin", "x64", "x86", "win64", "win32", "win_x64", "binaries", "shipping",
];
const RUNTIME_DIRECTORIES: &[&str] = &["engine", "data", "plugins", "mono", "il2cpp_data"];

fn directory_is_one_of(name: &str, names: &[&str]) -> bool {
    names
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

impl FileSignals {
    // OpenedExecutable holds the executable's directory and its ancestors open.
    fn inspect_nearby(&mut self, directory: &Path, exe_stem: &str) {
        let data_directory = format!("{exe_stem}_Data");
        let mut remaining = MAX_NEARBY_ENTRIES;
        let mut children = Vec::new();
        self.inspect_directory(
            directory,
            exe_stem,
            &data_directory,
            &mut remaining,
            Some(&mut children),
        );

        let mut binary_dir = directory;
        for _ in 0..2 {
            let Some(name) = binary_dir.file_name().and_then(|name| name.to_str()) else {
                break;
            };
            if remaining == 0 || !directory_is_one_of(name, BINARY_DIRECTORIES) {
                break;
            }
            let Some(parent) = binary_dir
                .parent()
                .filter(|path| path.file_name().is_some())
            else {
                break;
            };
            let layout =
                self.inspect_directory(parent, exe_stem, &data_directory, &mut remaining, None);
            // A packaged Unreal project can have its Engine directory above the project.
            self.engine |=
                name.eq_ignore_ascii_case("binaries") && layout.binaries && layout.content;
            binary_dir = parent;
        }

        for child in children {
            if remaining == 0 {
                break;
            }
            if let Ok(_guard) = open_component(&child, true) {
                self.inspect_directory(&child, exe_stem, &data_directory, &mut remaining, None);
            }
        }
    }

    fn inspect_directory(
        &mut self,
        directory: &Path,
        exe_stem: &str,
        data_directory: &str,
        remaining: &mut usize,
        mut children: Option<&mut Vec<PathBuf>>,
    ) -> DirectoryLayout {
        let Ok(entries) = fs::read_dir(directory) else {
            return DirectoryLayout::default();
        };
        let mut layout = DirectoryLayout::default();
        for entry in entries.take(*remaining) {
            *remaining -= 1;
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
            if metadata.is_file() {
                self.observe(&name);
                self.engine |= name.rsplit_once('.').is_some_and(|(stem, extension)| {
                    extension.eq_ignore_ascii_case("pck") && stem.eq_ignore_ascii_case(exe_stem)
                });
            } else if metadata.is_dir() {
                layout.engine |= name.eq_ignore_ascii_case("Engine");
                layout.binaries |= name.eq_ignore_ascii_case("Binaries");
                layout.content |= name.eq_ignore_ascii_case("Content");
                let own_data = !exe_stem.is_empty() && name.eq_ignore_ascii_case(data_directory);
                self.engine |= own_data;
                if let Some(children) = children.as_deref_mut()
                    && (own_data
                        || directory_is_one_of(&name, BINARY_DIRECTORIES)
                        || directory_is_one_of(&name, RUNTIME_DIRECTORIES))
                {
                    children.push(entry.path());
                }
            }
        }
        self.engine |= layout.engine && layout.binaries;
        layout
    }

    fn observe(&mut self, name: &str) {
        let name = name.to_ascii_lowercase();
        self.engine |= (name.starts_with("re_chunk_") && name.ends_with(".pak"))
            || matches!(
                name.as_str(),
                "unityplayer.dll"
                    | "gameassembly.dll"
                    | "godot.dll"
                    | "godotsharp.dll"
                    | "crysystem.dll"
                    | "cryengine.dll"
                    | "engine2.dll"
            );
        self.source_tier |= name == "tier0.dll";
        self.source_runtime |= name == "vstdlib.dll";
        self.desktop |= matches!(
            name.as_str(),
            "libcef.dll"
                | "electron.exe"
                | "chrome_elf.dll"
                | "app.asar"
                | "qt5core.dll"
                | "qt6core.dll"
                | "presentationframework.dll"
                | "wpfgfx_cor3.dll"
                | "wpfgfx_v0400.dll"
                | "webview2loader.dll"
                | "microsoft.ui.xaml.dll"
                | "microsoft.windowsappruntime.dll"
        );
        // Store SDKs also ship with utilities and do not count as game middleware.
        const MIDDLEWARE_PREFIXES: &[&str] = &[
            "xinput",
            "fmod",
            "wwise",
            "physx",
            "bink2w",
            "nvngx_dlss",
            "amd_fidelityfx",
            "xess",
        ];
        self.middleware |= matches!(
            name.as_str(),
            "dinput8.dll" | "dstorage.dll" | "dstoragecore.dll"
        ) || (name.ends_with(".dll")
            && MIDDLEWARE_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix)));
    }
}

#[cfg(test)]
mod tests;
