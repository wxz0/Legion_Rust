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
    #[serde(flatten)]
    profile: Profile,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Profile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_mask: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<u32>,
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

pub(crate) fn load(path: &Path, fingerprint: &Fingerprint) -> Option<Profile> {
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
    matching_profile(&data, fingerprint)
}

fn matching_profile(bytes: &[u8], fingerprint: &Fingerprint) -> Option<Profile> {
    let entry: Entry = serde_json::from_slice(bytes).ok()?;
    (entry.version == VERSION && entry.fingerprint == *fingerprint).then_some(entry.profile)
}

pub(crate) fn save(path: &Path, fingerprint: Fingerprint, profile: Profile) -> io::Result<()> {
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
                profile,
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
            profile: Profile {
                feature_mask: Some(25),
                capabilities: vec![0x0102_0000],
            },
        })
        .unwrap();
        let profile = matching_profile(&bytes, &Fingerprint::new("82wm", " LPCN65WW ")).unwrap();
        assert_eq!(profile.feature_mask, Some(25));
        assert_eq!(profile.capabilities, vec![0x0102_0000]);
        assert!(matching_profile(&bytes, &Fingerprint::new("82WM", "LPCN66WW")).is_none());
        assert!(matching_profile(&bytes, &Fingerprint::new("83G0", "LPCN65WW")).is_none());
        assert!(matching_profile(b"{}", &Fingerprint::new("82WM", "LPCN65WW")).is_none());
    }
}
