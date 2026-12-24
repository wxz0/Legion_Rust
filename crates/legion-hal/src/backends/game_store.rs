//! Read-only game hints from the interactive user's Windows GameConfigStore.
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use legion_common::{
    game_scheduler::{DiscoveredGame, GameSource},
    plugin_discovery::{
        is_auxiliary_executable, is_known_non_game_executable, is_launcher_executable,
        is_non_launcher_auxiliary_executable, is_uninstaller, is_uninstaller_description,
    },
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        },
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            Registry::{
                HKEY, KEY_READ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
                RegGetValueW, RegOpenCurrentUser, RegOpenKeyExW,
            },
            SystemInformation::GetWindowsDirectoryW,
        },
    },
    w,
};

use super::{
    exe_inspect::{CachedProfile, DrivePolicy, ExecutableProfile, OpenedExecutable},
    interactive_user,
};

const MAX_ENTRIES: u32 = 4096;
const MAX_VERSION_INFO_BYTES: u32 = 4 * 1024 * 1024;
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct GameStoreCache {
    games: Vec<DiscoveredGame>,
    profiles: HashMap<String, CachedProfile>,
    last_attempt: Option<Instant>,
}

impl GameStoreCache {
    pub fn invalidate(&mut self) {
        self.last_attempt = None;
    }

    /// Throttles failures too. A temporary registry error does not erase a previous good index.
    pub fn refresh(&mut self) -> io::Result<&[DiscoveredGame]> {
        let mut profiles = std::mem::take(&mut self.profiles);
        let result = self
            .refresh_with(Instant::now(), || {
                interactive_user::as_user(|| read_store_with_cache(&mut profiles))?
            })
            .map(|_| ());
        self.profiles = profiles;
        result?;
        Ok(&self.games)
    }

    pub fn cached(&self) -> &[DiscoveredGame] {
        &self.games
    }

    /// The profile captured during the latest successful scan of this path.
    pub fn cached_profile(&self, path: &str) -> Option<&ExecutableProfile> {
        let path = normalize_process_path(path)?;
        self.profiles.get(&path).map(|entry| &entry.profile)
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
    let mut profiles = HashMap::new();
    interactive_user::as_user(|| read_store_with_cache(&mut profiles))?
}

fn read_store_with_cache(
    profiles: &mut HashMap<String, CachedProfile>,
) -> io::Result<Vec<DiscoveredGame>> {
    let mut raw = null_mut();
    // Unlike the predefined HKCU handle, this resolves the calling thread's impersonated hive.
    status(unsafe { RegOpenCurrentUser(KEY_READ, &mut raw) })?;
    let user = Key(raw);
    let Some(children) = user.open(w!("System\\GameConfigStore\\Children"))? else {
        profiles.clear();
        return Ok(Vec::new());
    };
    let windows_dir = windows_directory()?;
    let canonical_windows = canonical_windows_directory(&windows_dir)?;
    let mut entries = Vec::new();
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
        let Some(path) = eligible_game_store_path(&raw_path, &windows_dir) else {
            continue;
        };
        // The Windows flags are undocumented and are not proof that an entry is an eligible game.
        let _flags = entry.flags();
        entries.push((path, entry.string(w!("DisplayName"))));
    }
    // Update cached profiles only after the registry pass has succeeded.
    let mut games = BTreeMap::new();
    let mut seen = HashSet::new();
    for (path, registry_name) in entries {
        if seen.contains(&path) {
            continue;
        }
        let Ok(mut image) = OpenedExecutable::open(
            &path,
            &windows_dir,
            &canonical_windows,
            DrivePolicy::FixedOnly,
        ) else {
            continue;
        };
        let Ok(profile) = image.cached_profile(profiles.entry(path.clone())) else {
            continue;
        };
        seen.insert(path.clone());
        if profile.excludes_game_discovery() {
            continue;
        }
        let executable = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        let display_name = registry_name
            .as_deref()
            .and_then(clean_display_name)
            .or_else(|| profile.display_name.clone())
            .unwrap_or_else(|| stem_display_name(Some(&image.real_path), &executable));
        games.entry(path.clone()).or_insert(DiscoveredGame {
            display_name,
            executable,
            full_path: Some(path),
            source: GameSource::GameConfigStore,
        });
    }
    profiles.retain(|path, _| seen.contains(path));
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

#[derive(Default)]
pub(super) struct ExecutableDetails {
    pub(super) display_name: Option<String>,
    pub(super) uninstaller: bool,
    pub(super) launcher: bool,
    pub(super) auxiliary: bool,
    pub(super) known_non_game: bool,
}

impl ExecutableDetails {
    fn observe_version_field(&mut self, field: &str, text: &str) {
        match field {
            "FileDescription" => {
                let filename = if text
                    .as_bytes()
                    .get(text.len().saturating_sub(4)..)
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".exe"))
                {
                    std::borrow::Cow::Borrowed(text)
                } else {
                    std::borrow::Cow::Owned(format!("{text}.exe"))
                };
                self.uninstaller |= is_uninstaller_description(text);
                self.launcher |= is_launcher_executable(&filename);
                self.auxiliary |= is_non_launcher_auxiliary_executable(&filename)
                    || ["Crash Reporter", "Crash Report Client", "Crash Handler"]
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(text));
                self.known_non_game |=
                    is_known_non_game_executable(&filename) || is_known_non_game_product(text);
            }
            "OriginalFilename" => {
                self.uninstaller |= is_uninstaller(text);
                self.launcher |= is_launcher_executable(text);
                self.auxiliary |= is_non_launcher_auxiliary_executable(text);
                self.known_non_game |= is_known_non_game_executable(text);
            }
            "ProductName" => self.known_non_game |= is_known_non_game_product(text),
            _ => {}
        }
        if matches!(field, "FileDescription" | "ProductName") && self.display_name.is_none() {
            self.display_name = clean_display_name(text);
        }
    }
}

fn is_known_non_game_product(name: &str) -> bool {
    // Product identities distinguish tools without classifying an entire publisher's catalog.
    const PRODUCTS: &[&str] = &[
        "Aseprite",
        "DisplayFusion",
        "Google Chrome",
        "Lossless Scaling",
        "Microsoft Edge",
        "Mozilla Firefox",
        "OBS Studio",
        "Soundpad",
        "Visual Studio Code",
        "Wallpaper Engine",
    ];
    PRODUCTS
        .iter()
        .any(|product| product.eq_ignore_ascii_case(name))
}

pub(super) fn read_exe_details(path: &Path) -> Option<ExecutableDetails> {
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
    let mut translations: Vec<_> = version_value(&buffer, w!("\\VarFileInfo\\Translation"), 1, 32)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| {
            [
                u16::from_le_bytes([bytes[0], bytes[1]]),
                u16::from_le_bytes([bytes[2], bytes[3]]),
            ]
        })
        .collect();
    for fallback in [[0x0409, 0x04B0], [0x0409, 0x04E4]] {
        if !translations.contains(&fallback) {
            translations.push(fallback);
        }
    }
    let mut details = ExecutableDetails::default();
    for field in ["FileDescription", "OriginalFilename", "ProductName"] {
        for &[lang, codepage] in &translations {
            let query: Vec<u16> = format!("\\StringFileInfo\\{lang:04x}{codepage:04x}\\{field}")
                .encode_utf16()
                .chain([0])
                .collect();
            let Some(value) = version_value(&buffer, query.as_ptr(), 2, 1024) else {
                continue;
            };
            let chars: Vec<_> = value
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| u16::from_le_bytes(pair))
                .take_while(|&unit| unit != 0)
                .collect();
            let text = String::from_utf16_lossy(&chars);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            details.observe_version_field(field, text);
        }
    }
    Some(details)
}

fn version_value(
    buffer: &[u8],
    query: *const u16,
    unit_size: usize,
    max_units: usize,
) -> Option<&[u8]> {
    let mut ptr = null_mut();
    let mut units = 0u32;
    if unsafe { VerQueryValueW(buffer.as_ptr().cast(), query, &mut ptr, &mut units) } == 0
        || units == 0
    {
        return None;
    }
    let offset = (ptr as usize).checked_sub(buffer.as_ptr() as usize)?;
    let len = (units as usize).min(max_units) * unit_size;
    buffer.get(offset..offset.checked_add(len)?)
}

pub(super) fn canonical_windows_directory(windows: &str) -> io::Result<String> {
    let canonical = std::fs::canonicalize(windows).unwrap_or_else(|_| windows.into());
    normalize_local(&canonical.to_string_lossy())
        .ok_or_else(|| io::Error::other("invalid canonical Windows directory"))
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

fn eligible_game_store_path(path: &str, windows: &str) -> Option<String> {
    eligible_path(path, windows).filter(|path| {
        !is_known_non_game_executable(path) && !is_non_launcher_auxiliary_executable(path)
    })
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
    fn game_store_prefilters_known_non_games_but_keeps_launchers_for_review() {
        let windows = r"c:\windows";
        for path in [
            r"D:\Apps\CHROME.EXE",
            r"D:\Apps\obs64.exe",
            r"D:\Apps\crashpad_handler.exe",
            r"D:\Games\Sample\unins000.exe",
        ] {
            assert!(eligible_game_store_path(path, windows).is_none(), "{path}");
        }
        assert!(eligible_game_store_path(r"D:\Games\Sample\GameLauncher.exe", windows).is_some());
    }

    #[test]
    fn version_resources_identify_tools_renamed_binaries_and_auxiliary_roles() {
        let mut product = ExecutableDetails::default();
        product.observe_version_field("FileDescription", "Example executable");
        product.observe_version_field("ProductName", "oBs Studio");
        assert!(product.known_non_game);
        assert_eq!(product.display_name.as_deref(), Some("Example executable"));

        let mut renamed = ExecutableDetails::default();
        renamed.observe_version_field("OriginalFilename", "msedge.exe");
        assert!(renamed.known_non_game);

        let mut auxiliary = ExecutableDetails::default();
        auxiliary.observe_version_field("FileDescription", "Crash Reporter");
        assert!(auxiliary.auxiliary);

        let mut launcher = ExecutableDetails::default();
        launcher.observe_version_field("FileDescription", "Example Launcher");
        assert!(launcher.launcher);
        assert!(!launcher.auxiliary);
        launcher.observe_version_field("OriginalFilename", "unins000.exe");
        assert!(launcher.uninstaller);

        let mut game = ExecutableDetails::default();
        game.observe_version_field("ProductName", "Soundpad Adventure");
        assert!(!game.known_non_game);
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
