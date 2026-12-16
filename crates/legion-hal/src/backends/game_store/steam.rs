//! Installed Steam games with a verified local executable, read only on explicit discovery.

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    ptr::null_mut,
};

use legion_common::game_scheduler::{DiscoveredGame, GameSource};
use windows_sys::{
    Win32::System::Registry::{HKEY_LOCAL_MACHINE, KEY_READ, RegOpenCurrentUser},
    w,
};

use super::{
    Key, clean_display_name, interactive_user, normalize_local, regular_local_file, status,
    windows_directory,
};

const MAX_METADATA: u64 = 2 * 1024 * 1024;
const MAX_LIBRARIES: usize = 64;
const MAX_MANIFESTS: usize = 4096;
const HUNT_APP_ID: u32 = 594650;

pub fn discover_steam_games() -> io::Result<Vec<DiscoveredGame>> {
    interactive_user::as_user(|| {
        let mut raw = null_mut();
        status(unsafe { RegOpenCurrentUser(KEY_READ, &mut raw) })?;
        let user = Key(raw);
        let machine = Key(HKEY_LOCAL_MACHINE);
        let roots = [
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
        ];
        let windows = windows_directory()?;
        Ok(scan(
            roots.into_iter().flatten().map(PathBuf::from),
            &windows,
        ))
    })?
}

fn scan(roots: impl IntoIterator<Item = PathBuf>, windows: &str) -> Vec<DiscoveredGame> {
    let mut libraries = BTreeSet::new();
    for root in roots {
        let Some(normalized) = normalize_local(&root.to_string_lossy()) else {
            continue;
        };
        let root = PathBuf::from(normalized);
        if let Some(text) = read_local(&root.join("steamapps/libraryfolders.vdf"))
            && let Some(paths) = library_paths(&text)
        {
            libraries.extend(paths.into_iter().take(MAX_LIBRARIES));
        }
        libraries.insert(root);
    }

    let mut seen_paths = BTreeSet::new();
    let mut games = Vec::new();
    for library in libraries.into_iter().take(MAX_LIBRARIES) {
        let steamapps = library.join("steamapps");
        // Check ancestors before enumerating a Steam-provided directory.
        if !super::regular_local_path(&steamapps.to_string_lossy(), false) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&steamapps) else {
            continue;
        };
        for entry in entries.flatten().take(MAX_MANIFESTS) {
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|name| {
                name.strip_prefix("appmanifest_")?
                    .strip_suffix(".acf")?
                    .parse::<u32>()
                    .ok()
            }) else {
                continue;
            };
            let Some(text) = read_local(&entry.path()) else {
                continue;
            };
            let Some((title, install_dir)) = installed_app(&text, id) else {
                continue;
            };
            let directory = steamapps.join("common").join(install_dir);
            let Some(path) = executable(id, &title, &directory, windows) else {
                continue;
            };
            if seen_paths.insert(path.clone()) {
                games.push(DiscoveredGame {
                    display_name: title,
                    executable: path.rsplit('\\').next().unwrap_or(&path).to_owned(),
                    full_path: Some(path),
                    source: GameSource::Steam,
                });
            }
        }
    }
    games.sort_by(|a, b| {
        a.display_name
            .cmp(&b.display_name)
            .then(a.full_path.cmp(&b.full_path))
    });
    games
}

fn read_local(path: &Path) -> Option<String> {
    let raw = normalize_local(&path.to_string_lossy())?;
    if !regular_local_file(&raw) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(raw)
        .ok()?
        .take(MAX_METADATA + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_METADATA {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn library_paths(text: &str) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    visit(text, |parents, key, value| {
        let is_library = match parents {
            [root, slot] => {
                root.eq_ignore_ascii_case("libraryfolders")
                    && slot.parse::<u32>().is_ok()
                    && key.eq_ignore_ascii_case("path")
            }
            [root] => root.eq_ignore_ascii_case("libraryfolders") && key.parse::<u32>().is_ok(),
            _ => false,
        };
        if is_library
            && paths.len() < MAX_LIBRARIES
            && let Some(path) = normalize_local(value)
        {
            paths.push(PathBuf::from(path));
        }
    })?;
    Some(paths)
}

fn installed_app(text: &str, expected_id: u32) -> Option<(String, String)> {
    let (mut id, mut title, mut directory, mut flags) = (None, None, None, None);
    visit(text, |parents, key, value| {
        if !matches!(parents, [root] if root.eq_ignore_ascii_case("AppState")) {
            return;
        }
        match key.to_ascii_lowercase().as_str() {
            "appid" => id = value.parse::<u32>().ok(),
            "name" => title = clean_display_name(value),
            "installdir" => directory = Some(value.to_owned()),
            "stateflags" => flags = value.parse::<u32>().ok(),
            _ => {}
        }
    })?;
    if id? != expected_id || flags? & 4 == 0 {
        return None;
    }
    let directory = directory?;
    let mut parts = Path::new(&directory).components();
    if !matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    ) || directory.contains(['\\', '/', ':'])
    {
        return None;
    }
    Some((title?, directory))
}

fn executable(id: u32, title: &str, directory: &Path, windows: &str) -> Option<String> {
    let checked = |file: &Path| {
        let path = super::eligible_path(&file.to_string_lossy(), windows)?;
        regular_local_file(&path).then_some(path)
    };
    // Steam's install manifest has no executable field. This title has a separate
    // bootstrapper at its root; the scheduler needs the persistent game process.
    if id == HUNT_APP_ID {
        return checked(&directory.join("bin/win_x64/HuntGame.exe"));
    }

    let title = normalized_name(title);
    let install_name = normalized_name(directory.file_name()?.to_str()?);
    if title.is_empty() || install_name.is_empty() {
        return None;
    }
    let mut matches = BTreeSet::new();
    for relative in ["", "bin", "bin/win64", "bin/win_x64", "Binaries/Win64"] {
        let folder = directory.join(relative);
        if !super::regular_local_path(&folder.to_string_lossy(), false) {
            continue;
        }
        let Ok(files) = fs::read_dir(folder) else {
            continue;
        };
        for file in files.flatten().take(256) {
            let path = file.path();
            if !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let stem = normalized_name(stem);
            if (stem == title || stem == install_name)
                && let Some(path) = checked(&path)
            {
                matches.insert(path);
            }
        }
    }
    (matches.len() == 1).then(|| matches.pop_first()).flatten()
}

fn normalized_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// Steam writes quoted KeyValues and nested objects. Visit values with their object path
// so an app's nested depot or update data cannot override its top-level install metadata.
fn visit(text: &str, mut pair: impl FnMut(&[String], &str, &str)) -> Option<()> {
    let mut input = text.trim_start_matches('\u{feff}').as_bytes();
    let mut parents = Vec::new();
    loop {
        skip_space_and_comments(&mut input);
        match input.first()? {
            b'}' => {
                parents.pop()?;
                input = input.get(1..)?;
            }
            _ => {
                let key = quoted(&mut input)?;
                skip_space_and_comments(&mut input);
                if input.first() == Some(&b'{') {
                    if parents.len() >= 16 {
                        return None;
                    }
                    parents.push(key);
                    input = input.get(1..)?;
                } else {
                    let value = quoted(&mut input)?;
                    pair(&parents, &key, &value);
                }
            }
        }
        skip_space_and_comments(&mut input);
        if input.is_empty() {
            return parents.is_empty().then_some(());
        }
    }
}

fn skip_space_and_comments(input: &mut &[u8]) {
    loop {
        while input.first().is_some_and(u8::is_ascii_whitespace) {
            *input = &input[1..];
        }
        if !input.starts_with(b"//") {
            break;
        }
        *input = input
            .iter()
            .position(|b| *b == b'\n')
            .map_or(&[], |end| &input[end..]);
    }
}

fn quoted(input: &mut &[u8]) -> Option<String> {
    *input = input.strip_prefix(b"\"")?;
    let mut value = Vec::new();
    while let Some((&byte, rest)) = input.split_first() {
        *input = rest;
        match byte {
            b'"' => return String::from_utf8(value).ok(),
            b'\\' if matches!(input.first(), Some(b'\\' | b'"')) => {
                let (&escaped, rest) = input.split_first()?;
                value.push(escaped);
                *input = rest;
            }
            _ => value.push(byte),
        }
    }
    None
}

#[cfg(test)]
mod tests;
