use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

const VERSION: u16 = 1;
const MAX_BYTES: u64 = 8192;

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct Fingerprint {
    machine_type: String,
    bios_version: String,
}

impl Fingerprint {
    pub fn new(machine_type: &str, bios_version: &str) -> Self {
        Self {
            machine_type: machine_type.to_ascii_uppercase(),
            bios_version: bios_version.trim().to_ascii_uppercase(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Entry {
    version: u16,
    fingerprint: Fingerprint,
    feature_mask: u32,
}

pub(crate) fn default_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .map(|base| {
            PathBuf::from(base)
                .join("LegionRust")
                .join("firmware-profile.json")
        })
}

pub(crate) fn load(path: &Path, fingerprint: &Fingerprint) -> Option<u32> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() as u64 > MAX_BYTES {
        return None;
    }
    matching_mask(&data, fingerprint)
}

fn matching_mask(bytes: &[u8], fingerprint: &Fingerprint) -> Option<u32> {
    let entry: Entry = serde_json::from_slice(bytes).ok()?;
    (entry.version == VERSION && entry.fingerprint == *fingerprint).then_some(entry.feature_mask)
}

pub(crate) fn save(path: &Path, fingerprint: Fingerprint, feature_mask: u32) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("cache parent is unavailable"))?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!("firmware-profile-{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = (|| {
        serde_json::to_writer(
            &mut file,
            &Entry {
                version: VERSION,
                fingerprint,
                feature_mask,
            },
        )?;
        file.flush()?;
        file.sync_all()
    })();
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidates_cache_on_bios_upgrade_or_machine_type_change() {
        let original = Fingerprint::new("82WM", "LPCN65WW");
        let bytes = serde_json::to_vec(&Entry {
            version: VERSION,
            fingerprint: original,
            feature_mask: 25,
        })
        .unwrap();
        assert_eq!(
            matching_mask(&bytes, &Fingerprint::new("82wm", " LPCN65WW ")),
            Some(25)
        );
        assert_eq!(
            matching_mask(&bytes, &Fingerprint::new("82WM", "LPCN66WW")),
            None
        );
        assert_eq!(
            matching_mask(&bytes, &Fingerprint::new("83G0", "LPCN65WW")),
            None
        );
        assert_eq!(
            matching_mask(b"{}", &Fingerprint::new("82WM", "LPCN65WW")),
            None
        );
    }
}
