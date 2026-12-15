//! Read-only game hints from the interactive user's Windows GameConfigStore.
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use legion_common::game_scheduler::{DiscoveredGame, GameSource};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        Storage::FileSystem::GetDriveTypeW,
        System::{
            Registry::{
                HKEY, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
                RegGetValueW, RegOpenCurrentUser, RegOpenKeyExW,
            },
            SystemInformation::GetWindowsDirectoryW,
            WindowsProgramming::DRIVE_FIXED,
        },
    },
    w,
};

use super::interactive_user;

const MAX_ENTRIES: u32 = 4096;
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct GameStoreCache {
    games: Vec<DiscoveredGame>,
    last_attempt: Option<Instant>,
}

impl GameStoreCache {
    pub fn invalidate(&mut self) {
        self.last_attempt = None;
    }

    /// Throttles failures too. A temporary registry error does not erase a previous good index.
    pub fn refresh(&mut self) -> io::Result<&[DiscoveredGame]> {
        self.refresh_with(Instant::now(), discover_games)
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
    interactive_user::as_user(read_store)?
}

fn read_store() -> io::Result<Vec<DiscoveredGame>> {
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
        let Some(path) = eligible_path(&raw_path, &windows_dir) else {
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
        let display_name = entry
            .string(w!("DisplayName"))
            .or_else(|| entry.string(w!("TitleId")))
            .map(|name| {
                name.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(128)
                    .collect::<String>()
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| executable.clone());
        games.entry(path.clone()).or_insert(DiscoveredGame {
            display_name,
            executable,
            full_path: Some(path),
            source: GameSource::GameConfigStore,
        });
    }
    Ok(games.into_values().collect())
}

fn regular_local_file(path: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    let root: Vec<_> = path[..3].encode_utf16().chain([0]).collect();
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return false;
    }
    let path = Path::new(path);
    let components: Vec<_> = path.ancestors().collect();
    // Reject junctions and symbolic links starting at the root: don't follow a registry
    // entry to an unrelated share or device. Query only as the interactive user.
    components.into_iter().rev().all(|component| {
        component.symlink_metadata().is_ok_and(|info| {
            info.file_attributes() & 0x400 == 0
                && if component == path {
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

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn open(&self, subkey: *const u16) -> io::Result<Option<Self>> {
        let mut key = null_mut();
        match unsafe { RegOpenKeyExW(self.0, subkey, 0, KEY_READ, &mut key) } {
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
    #[ignore = "read-only opt-in Windows GameConfigStore smoke"]
    fn read_interactive_game_store() {
        let games = discover_games().unwrap();
        println!(
            "GameConfigStore contains {} eligible installed games",
            games.len()
        );
    }
}
