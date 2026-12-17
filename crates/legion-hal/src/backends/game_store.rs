//! Read-only game hints from the interactive user's Windows GameConfigStore.
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use legion_common::{
    game_scheduler::{DiscoveredGame, GameSource},
    plugin_discovery::{RegisteredInstall, is_auxiliary_executable},
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        Storage::FileSystem::{
            GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
        },
        System::{
            Registry::{
                HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
                RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
                RegOpenCurrentUser, RegOpenKeyExW,
            },
            SystemInformation::GetWindowsDirectoryW,
            WindowsProgramming::DRIVE_FIXED,
        },
    },
    w,
};

use super::interactive_user;

mod steam;
pub use steam::steam_roots;

pub fn ubisoft_installs() -> io::Result<Vec<RegisteredInstall>> {
    let mut installs = BTreeMap::new();
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        let Some(root) = Key::open_with(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Ubisoft\\Launcher\\Installs"),
            KEY_READ | view,
        )?
        else {
            continue;
        };
        for index in 0..256 {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let status_code = unsafe {
                RegEnumKeyExW(
                    root.0,
                    index,
                    name.as_mut_ptr(),
                    &mut len,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if status_code == ERROR_NO_MORE_ITEMS {
                break;
            }
            status(status_code)?;
            let id = String::from_utf16_lossy(&name[..len as usize]);
            if id.is_empty() || !id.bytes().all(|ch| ch.is_ascii_digit()) {
                continue;
            }
            let Some(key) = Key::open_with(root.0, name.as_ptr(), KEY_READ | view)? else {
                continue;
            };
            let Some(directory) = key
                .string(w!("InstallDir"))
                .and_then(|path| normalize_local(&path))
            else {
                continue;
            };
            let executable = key.string(w!("Executable"));
            installs
                .entry((directory.clone(), id.clone()))
                .or_insert(RegisteredInstall {
                    id,
                    directory,
                    executable,
                });
        }
    }
    Ok(installs.into_values().collect())
}

const MAX_ENTRIES: u32 = 4096;
const MAX_VERSION_INFO_BYTES: u32 = 4 * 1024 * 1024;
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct GameStoreCache {
    games: Vec<DiscoveredGame>,
    version_names: HashMap<String, Option<String>>,
    last_attempt: Option<Instant>,
}

impl GameStoreCache {
    pub fn invalidate(&mut self) {
        self.last_attempt = None;
    }

    /// Throttles failures too. A temporary registry error does not erase a previous good index.
    pub fn refresh(&mut self) -> io::Result<&[DiscoveredGame]> {
        let mut version_names = std::mem::take(&mut self.version_names);
        let result = self
            .refresh_with(Instant::now(), || {
                interactive_user::as_user(|| read_store_with_cache(&mut version_names))?
            })
            .map(|_| ());
        self.version_names = version_names;
        result?;
        Ok(&self.games)
    }

    pub fn cached(&self) -> &[DiscoveredGame] {
        &self.games
    }

    fn refresh_with(
        &mut self,
        now: Instant,
        load: impl FnOnce() -> io::Result<Vec<DiscoveredGame>>,
    ) -> io::Result<&[DiscoveredGame]> {
        if self
            .last_attempt
            .is_none_or(|last| now.saturating_duration_since(last) >= REFRESH)
        {
            self.last_attempt = Some(now);
            self.games = load()?;
        }
        Ok(&self.games)
    }
}

pub fn discover_games() -> io::Result<Vec<DiscoveredGame>> {
    let mut version_names = HashMap::new();
    interactive_user::as_user(|| read_store_with_cache(&mut version_names))?
}

fn read_store_with_cache(
    version_names: &mut HashMap<String, Option<String>>,
) -> io::Result<Vec<DiscoveredGame>> {
    let mut raw = null_mut();
    // Unlike the predefined HKCU handle, this resolves the calling thread's impersonated hive.
    status(unsafe { RegOpenCurrentUser(KEY_READ, &mut raw) })?;
    let user = Key(raw);
    let Some(children) = user.open(w!("System\\GameConfigStore\\Children"))? else {
        return Ok(Vec::new());
    };
    let windows_dir = windows_directory()?;
    let canonical_windows =
        std::fs::canonicalize(&windows_dir).unwrap_or_else(|_| windows_dir.clone().into());
    let canonical_windows = normalize_local(&canonical_windows.to_string_lossy())
        .ok_or_else(|| io::Error::other("invalid canonical Windows directory"))?;
    let mut games = BTreeMap::new();
    let mut key_name = [0u16; 256];
    for index in 0..MAX_ENTRIES {
        let mut len = key_name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                children.0,
                index,
                key_name.as_mut_ptr(),
                &mut len,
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
        key_name[len as usize] = 0;
        let Some(entry) = children.open(key_name.as_ptr())? else {
            continue;
        };
        let Some(raw_path) = entry.string(w!("MatchedExeFullPath")) else {
            continue;
        };
        let Some(path) = eligible_discovery_path(&raw_path, &windows_dir) else {
            continue;
        };
        // The Windows flags are undocumented and are not proof that an entry is an eligible game.
        let _flags = entry.flags();
        if !regular_local_file(&path) {
            continue;
        }
        let Ok(real_path) = std::fs::canonicalize(&path) else {
            continue;
        };
        if eligible_path(&real_path.to_string_lossy(), &canonical_windows).is_none() {
            continue;
        }
        let executable = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        let display_name = resolve_display_name(
            entry.string(w!("DisplayName")).as_deref(),
            &path,
            &real_path,
            &executable,
            version_names,
        );
        games.entry(path.clone()).or_insert(DiscoveredGame {
            display_name,
            executable,
            full_path: Some(path),
            source: GameSource::GameConfigStore,
        });
    }
    version_names.retain(|path, _| games.contains_key(path));
    Ok(games.into_values().collect())
}

pub fn stem_display_name(full_path: Option<&Path>, executable: &str) -> String {
    full_path
        .and_then(|path| path.file_stem())
        .and_then(|stem| stem.to_str())
        .and_then(clean_display_name)
        .unwrap_or_else(|| {
            executable
                .strip_suffix(".exe")
                .or_else(|| executable.strip_suffix(".EXE"))
                .filter(|stem| !stem.is_empty())
                .unwrap_or(executable)
                .to_owned()
        })
}

fn resolve_display_name(
    registry_name: Option<&str>,
    normalized_path: &str,
    real_path: &Path,
    executable: &str,
    version_names: &mut HashMap<String, Option<String>>,
) -> String {
    if let Some(name) = registry_name.and_then(clean_display_name) {
        return name;
    }
    let version_name = version_names
        .entry(normalized_path.to_owned())
        .or_insert_with(|| read_exe_display_name(real_path));
    if let Some(name) = version_name.clone() {
        return name;
    }
    stem_display_name(Some(real_path), executable)
}

fn clean_display_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed.starts_with('@') || trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ms-resource:")
        || lower.starts_with("todo:")
        || matches!(
            lower.as_str(),
            "unrealengine"
                | "unreal engine"
                | "unityplayer"
                | "unity"
                | "bootstrappackagedgame"
                | "application"
                | "game"
                | "client"
                | "launcher"
                | "executable"
        )
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn read_exe_display_name(path: &Path) -> Option<String> {
    let raw = path.to_string_lossy();
    let plain = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let wide: Vec<u16> = plain.encode_utf16().chain([0]).collect();
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(wide.as_ptr(), &mut handle) };
    if size == 0 || size > MAX_VERSION_INFO_BYTES {
        return None;
    }
    let mut buffer = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(wide.as_ptr(), 0, size, buffer.as_mut_ptr().cast()) } == 0 {
        return None;
    }
    let mut translations = Vec::new();
    let mut ptr = null_mut();
    let mut len = 0u32;
    if unsafe {
        VerQueryValueW(
            buffer.as_ptr().cast(),
            w!("\\VarFileInfo\\Translation"),
            &mut ptr,
            &mut len,
        )
    } != 0
        && !ptr.is_null()
        && len >= 4
    {
        let count = (len as usize / 4).min(8);
        let pairs = unsafe { std::slice::from_raw_parts(ptr as *const [u16; 2], count) };
        translations.extend_from_slice(pairs);
    }
    for fallback in [[0x0409, 0x04B0], [0x0409, 0x04E4]] {
        if !translations.contains(&fallback) {
            translations.push(fallback);
        }
    }
    for field in ["FileDescription", "ProductName"] {
        for &[lang, codepage] in &translations {
            let query: Vec<u16> = format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\{field}")
                .encode_utf16()
                .chain([0])
                .collect();
            let mut value_ptr = null_mut();
            let mut value_len = 0u32;
            if unsafe {
                VerQueryValueW(
                    buffer.as_ptr().cast(),
                    query.as_ptr(),
                    &mut value_ptr,
                    &mut value_len,
                )
            } != 0
                && !value_ptr.is_null()
                && value_len > 0
            {
                let slice = unsafe {
                    std::slice::from_raw_parts(value_ptr as *const u16, value_len as usize)
                };
                let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                let text = String::from_utf16_lossy(&slice[..end]);
                if let Some(name) = clean_display_name(&text) {
                    return Some(name);
                }
            }
        }
    }
    None
}

fn regular_local_file(path: &str) -> bool {
    regular_local_path(path, true)
}

fn regular_local_path(path: &str, file: bool) -> bool {
    use std::os::windows::fs::MetadataExt;
    let Some(path) = normalize_local(path) else {
        return false;
    };
    let root: Vec<_> = path[..3].encode_utf16().chain([0]).collect();
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return false;
    }
    let path = Path::new(&path);
    let components: Vec<_> = path.ancestors().collect();
    // Reject junctions and symbolic links starting at the root: don't follow a registry
    // entry to an unrelated share or device. Query only as the interactive user.
    components.into_iter().rev().all(|component| {
        component.symlink_metadata().is_ok_and(|info| {
            info.file_attributes() & 0x400 == 0
                && if component == path && file {
                    info.is_file()
                } else {
                    info.is_dir()
                }
        })
    })
}

pub fn windows_directory() -> io::Result<String> {
    let mut path = [0u16; 512];
    let len = unsafe { GetWindowsDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len >= path.len() {
        return Err(io::Error::other("Windows directory unavailable"));
    }
    normalize_local(&String::from_utf16_lossy(&path[..len]))
        .ok_or_else(|| io::Error::other("invalid Windows directory"))
}

/// Normalize drive paths only; no device namespaces, ADS, traversal or network I/O.
pub(super) fn normalize_local(source: &str) -> Option<String> {
    let path = source.replace('/', "\\");
    let path = path.strip_prefix(r"\\?\").unwrap_or(&path);
    let bytes = path.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1..3] != *b":\\" {
        return None;
    }
    let rest = path[3..].trim_end_matches('\\');
    if !rest.is_empty()
        && rest.split('\\').any(|piece| {
            piece.is_empty()
                || piece.ends_with(['.', ' '])
                || piece.contains([':', '*', '?', '"', '<', '>', '|'])
                || piece.chars().any(char::is_control)
        })
    {
        return None;
    }
    Some(path[..3 + rest.len()].to_lowercase())
}

pub fn normalize_process_path(path: &str) -> Option<String> {
    normalize_local(path)
}

pub(super) fn under(path: &str, directory: &str) -> bool {
    path == directory
        || path
            .strip_prefix(directory)
            .is_some_and(|rest| directory.ends_with('\\') || rest.starts_with('\\'))
}

pub fn eligible_path(path: &str, windows: &str) -> Option<String> {
    let path = normalize_local(path)?;
    (path.ends_with(".exe") && !under(&path, windows)).then_some(path)
}

pub fn discovery_executable(path: &str) -> Option<String> {
    eligible_discovery_path(path, &windows_directory().ok()?)
}

fn eligible_discovery_path(path: &str, windows: &str) -> Option<String> {
    eligible_path(path, windows).filter(|path| !is_auxiliary_executable(path))
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(&self, subkey: *const u16) -> io::Result<Option<Self>> {
        Self::open_with(self.0, subkey, KEY_READ)
    }

    fn open_with(root: HKEY, subkey: *const u16, access: u32) -> io::Result<Option<Self>> {
        let mut key = null_mut();
        match unsafe { RegOpenKeyExW(root, subkey, 0, access, &mut key) } {
            ERROR_SUCCESS => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            err => Err(io::Error::from_raw_os_error(err as i32)),
        }
    }

    fn string(&self, field: *const u16) -> Option<String> {
        let mut data = [0u16; 2048];
        let mut bytes = size_of_val(&data) as u32;
        status(unsafe {
            RegGetValueW(
                self.0,
                null(),
                field,
                RRF_RT_REG_SZ,
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        })
        .ok()?;
        let data = data.get(..bytes as usize / 2)?;
        let text = data.strip_suffix(&[0])?;
        if text.contains(&0) {
            return None;
        }
        String::from_utf16(text).ok()
    }

    fn flags(&self) -> Option<u32> {
        let mut flags = 0u32;
        let mut bytes = size_of_val(&flags) as u32;
        status(unsafe {
            RegGetValueW(
                self.0,
                null(),
                w!("Flags"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut flags as *mut u32).cast(),
                &mut bytes,
            )
        })
        .ok()?;
        Some(flags)
    }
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

    #[test]
    fn normalizes_game_paths_and_filters_system_or_ambiguous_paths() {
        let windows = r"c:\windows";
        assert_eq!(
            eligible_path(r"\\?\D:\Games\Foo.EXE", windows).as_deref(),
            Some(r"d:\games\foo.exe")
        );
        assert!(eligible_path(r"C:/WindowsOld/Game.exe", windows).is_some());
        for bad in [
            r"C:/Windows/System32/Foo.EXE",
            r"C:\Games\..\foo.exe",
            r"\\host\share\foo.exe",
            r"C:foo.exe",
            r"C:\Game.exe:alternate.exe",
            r"C:\Games\foo.exe ",
        ] {
            assert!(eligible_path(bad, windows).is_none(), "{bad}");
        }
    }

    #[test]
    fn discovery_skips_auxiliary_executables_in_game_directories() {
        let windows = r"c:\windows";
        assert!(
            eligible_discovery_path(r"D:\Games\REPO\UnityCrashHandler64.exe", windows).is_none()
        );
        assert_eq!(
            eligible_discovery_path(r"D:\Games\REPO\REPO.exe", windows).as_deref(),
            Some(r"d:\games\repo\repo.exe")
        );
    }

    #[test]
    fn refresh_is_throttled_including_errors() {
        let now = Instant::now();
        let mut cache = GameStoreCache::default();
        assert!(
            cache
                .refresh_with(now, || Err(io::Error::other("unavailable")))
                .is_err()
        );
        assert!(
            cache
                .refresh_with(now + Duration::from_secs(29), || panic!("too soon"))
                .unwrap()
                .is_empty()
        );
        assert!(cache.refresh_with(now + REFRESH, || Ok(Vec::new())).is_ok());
        cache.invalidate();
        assert!(
            cache
                .refresh_with(now + REFRESH, || Err(io::Error::other("retry immediately")))
                .is_err()
        );
    }

    #[test]
    fn rejects_numeric_or_generic_display_names_and_falls_back_to_original_case_stem() {
        assert_eq!(clean_display_name("1757939507"), None);
        assert_eq!(clean_display_name(" 2081130223 "), None);
        assert_eq!(clean_display_name("@C:\\App\\res.dll,-101"), None);
        assert_eq!(clean_display_name("ms-resource:AppDisplayName"), None);
        assert_eq!(clean_display_name("Unreal Engine"), None);
        assert_eq!(clean_display_name("BootstrapPackagedGame"), None);
        assert_eq!(
            clean_display_name("Stardew Valley").as_deref(),
            Some("Stardew Valley")
        );
        assert_eq!(
            stem_display_name(
                Some(Path::new(r"D:\Steam\Stardew Valley\Stardew Valley.exe")),
                "stardew valley.exe"
            ),
            "Stardew Valley"
        );
        assert_eq!(stem_display_name(None, "justcause3.exe"), "justcause3");
    }

    #[test]
    #[ignore = "read-only opt-in Windows GameConfigStore smoke"]
    fn read_interactive_game_store() {
        let games = discover_games().unwrap();
        println!(
            "GameConfigStore contains {} eligible installed games",
            games.len()
        );
    }
}
