use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, Metadata, OpenOptions},
    io::{Cursor, Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::{SigningDomain, TrustError, Version, decode_sha256, sha256};

pub const MAX_ARCHIVE_SIZE: usize = 2 * 1024 * 1024;
pub const MAX_UNPACKED_SIZE: usize = 4 * 1024 * 1024;
pub const MAX_FILE_SIZE: usize = 256 * 1024;
pub const MAX_WASM_ARCHIVE_SIZE: usize = 4 * 1024 * 1024;
pub const MAX_WASM_UNPACKED_SIZE: usize = 8 * 1024 * 1024;
pub const MAX_WASM_FILE_SIZE: usize = 2 * 1024 * 1024;
pub const MAX_FILES: usize = 64;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub schema_version: u32,
    pub product: String,
    pub id: String,
    pub version: String,
    pub host_version: u32,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    pub trust_tier: String,
    pub publisher: String,
    pub key_id: String,
    pub declared_permissions: Vec<String>,
    pub entry: String,
    pub files: Vec<PackageFile>,
}

impl PackageManifest {
    pub fn runtime_kind(&self) -> &str {
        self.runtime.as_deref().unwrap_or("lua")
    }
}

pub fn max_archive_size_for_runtime(runtime: &str) -> usize {
    if runtime == "wasm" {
        MAX_WASM_ARCHIVE_SIZE
    } else {
        MAX_ARCHIVE_SIZE
    }
}

pub fn max_unpacked_size_for_runtime(runtime: &str) -> usize {
    if runtime == "wasm" {
        MAX_WASM_UNPACKED_SIZE
    } else {
        MAX_UNPACKED_SIZE
    }
}

pub fn max_file_size_for_runtime(runtime: &str) -> usize {
    if runtime == "wasm" {
        MAX_WASM_FILE_SIZE
    } else {
        MAX_FILE_SIZE
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub sha256: String,
    pub size: usize,
}

#[derive(Debug)]
pub struct VerifiedPackage {
    manifest: PackageManifest,
    files: BTreeMap<String, Vec<u8>>,
    manifest_bytes: Vec<u8>,
    signature: Vec<u8>,
}

impl VerifiedPackage {
    pub fn manifest(&self) -> &PackageManifest {
        &self.manifest
    }

    pub fn files(&self) -> &BTreeMap<String, Vec<u8>> {
        &self.files
    }

    /// Write into a new staging directory owned by the ordinary UI user.
    /// The caller publishes the complete staging directory by renaming it.
    pub fn extract_to_new_directory(&self, staging: &Path) -> Result<(), TrustError> {
        if !staging.is_absolute()
            || staging.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
        {
            return Err(TrustError::Package("invalid staging path"));
        }
        let parent = staging
            .parent()
            .ok_or(TrustError::Package("missing staging parent"))?;
        validate_directory(parent)?;
        fs::create_dir(staging)?;
        for (path, bytes) in &self.files {
            let target = staging.join(path);
            let parent = target.parent().expect("package paths are relative files");
            create_subdirs(staging, parent)?;
            write_new(&target, bytes)?;
        }
        validate_directory(staging)?;
        write_new(&staging.join("package.json"), &self.manifest_bytes)?;
        write_new(&staging.join("package.sig"), &self.signature)?;
        Ok(())
    }
}

pub fn read_archive(
    archive: &[u8],
    manifest: &[u8],
    signature: &[u8],
) -> Result<VerifiedPackage, TrustError> {
    let parsed = authenticate_manifest(manifest, signature)?;
    let files = unpack(archive, &parsed)?;
    finish(parsed, manifest, signature, files)
}

/// Verify the complete set of files already read into memory. Metadata must be read separately
/// and the caller must collect every file, including unexpected files.
pub fn verify_package(
    manifest: &[u8],
    signature: &[u8],
    files: BTreeMap<String, Vec<u8>>,
) -> Result<VerifiedPackage, TrustError> {
    finish(
        authenticate_manifest(manifest, signature)?,
        manifest,
        signature,
        files,
    )
}

fn authenticate_manifest(bytes: &[u8], signature: &[u8]) -> Result<PackageManifest, TrustError> {
    let manifest = parse_manifest(bytes)?;
    SigningDomain::Plugin.verify(&manifest.key_id, bytes, signature)?;
    Ok(manifest)
}

fn parse_manifest(bytes: &[u8]) -> Result<PackageManifest, TrustError> {
    if bytes.len() > MAX_FILE_SIZE {
        return Err(TrustError::Limit("manifest size"));
    }
    let manifest: PackageManifest = serde_json::from_slice(bytes)?;
    let runtime = manifest.runtime_kind();
    let valid_entry = match runtime {
        "lua" => manifest.entry.ends_with(".lua"),
        "wasm" => manifest.entry.ends_with(".wasm"),
        _ => false,
    };
    if manifest.schema_version != 1
        || manifest.product != "LegionRust"
        || !is_plugin_id(&manifest.id)
        || !matches!(
            manifest.kind.as_str(),
            "plugin" | "event" | "game_discovery"
        )
        || !matches!(manifest.trust_tier.as_str(), "official" | "community")
        || manifest.publisher.trim().is_empty()
        || !valid_entry
    {
        return Err(TrustError::Package("invalid package identity"));
    }
    Version::parse(&manifest.version)?;
    if manifest.files.len() > MAX_FILES {
        return Err(TrustError::Limit("file count"));
    }
    let file_limit = max_file_size_for_runtime(runtime);
    let unpacked_limit = max_unpacked_size_for_runtime(runtime);
    let mut nodes = BTreeMap::new();
    let mut files = BTreeSet::new();
    let mut size = 0;
    for file in &manifest.files {
        if !is_package_path_for_runtime(&file.path, runtime) || !files.insert(file.path.as_str()) {
            return Err(TrustError::Package("invalid or duplicate file path"));
        }
        register_path(&mut nodes, &file.path, false)?;
        for (index, _) in file.path.match_indices('/') {
            register_path(&mut nodes, &file.path[..index], true)?;
        }
        decode_sha256(&file.sha256)?;
        if file.size > file_limit {
            return Err(TrustError::Limit("file size"));
        }
        size += file.size;
        if size > unpacked_limit {
            return Err(TrustError::Limit("unpacked size"));
        }
    }
    if !files.contains("manifest.toml") || !files.contains(manifest.entry.as_str()) {
        return Err(TrustError::Package("missing manifest or entry point"));
    }
    Ok(manifest)
}

fn register_path<'a>(
    nodes: &mut BTreeMap<String, (&'a str, bool)>,
    path: &'a str,
    directory: bool,
) -> Result<(), TrustError> {
    if let Some(previous) = nodes.insert(path.to_ascii_lowercase(), (path, directory))
        && previous != (path, directory)
    {
        return Err(TrustError::Package("conflicting Windows paths"));
    }
    Ok(())
}

pub fn is_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        })
        && !is_windows_device(id)
}

fn is_windows_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

pub fn is_package_path(path: &str) -> bool {
    is_package_path_for_runtime(path, "lua")
}

pub fn is_package_path_for_runtime(path: &str, runtime: &str) -> bool {
    path.len() <= 240
        && !path.eq_ignore_ascii_case("package.json")
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.ends_with('.')
                && !is_windows_device(part)
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'.' | b'-' | b'_'))
        })
        && path.rsplit_once('.').is_some_and(|(_, ext)| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "toml" | "lua" | "json" | "md"
            ) || (runtime == "wasm" && ext.eq_ignore_ascii_case("wasm"))
        })
}

fn unpack(
    bytes: &[u8],
    manifest: &PackageManifest,
) -> Result<BTreeMap<String, Vec<u8>>, TrustError> {
    if bytes.len() > max_archive_size_for_runtime(manifest.runtime_kind()) {
        return Err(TrustError::Limit("archive size"));
    }
    let directory = validate_zip_directory(bytes, manifest.files.len())?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() != manifest.files.len() || archive.central_directory_start() != directory {
        return Err(TrustError::Package(
            "archive file count differs from manifest",
        ));
    }
    let expected: BTreeMap<_, _> = manifest
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.size))
        .collect();
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        // DOS reparse points have already been checked in the directory records.
        if !entry.is_file()
            || entry.encrypted()
            || entry
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
        {
            return Err(TrustError::Package("archive entry is not a plain file"));
        }
        let path = std::str::from_utf8(entry.name_raw())
            .map_err(|_| TrustError::Package("archive path is not UTF-8"))?
            .to_owned();
        let size = *expected
            .get(path.as_str())
            .ok_or(TrustError::Package("unexpected archive path"))?;
        if entry.size() != size as u64 {
            return Err(TrustError::SizeMismatch);
        }
        let mut content = Vec::with_capacity(size);
        entry.take(size as u64 + 1).read_to_end(&mut content)?;
        if files.insert(path, content).is_some() {
            return Err(TrustError::Package("duplicate archive entry"));
        }
    }
    Ok(files)
}

fn validate_zip_directory(bytes: &[u8], expected: usize) -> Result<u64, TrustError> {
    const END_SIZE: usize = 22;
    const HEADER_SIZE: usize = 46;
    let invalid = || TrustError::Package("invalid ZIP central directory");
    let end_offset = bytes.len().checked_sub(END_SIZE).ok_or_else(invalid)?;
    let end = &bytes[end_offset..];
    // Published plugin archives are single-disk, ZIP32 archives with no archive comment.
    // Bound the on-disk count before the ZIP parser can coalesce repeated names.
    if &end[..8] != b"PK\x05\x06\x00\x00\x00\x00"
        || end[20..22] != [0, 0]
        || le_u16(end, 8) != expected
        || le_u16(end, 10) != expected
    {
        return Err(invalid());
    }
    let size = le_u32(end, 12);
    let start = le_u32(end, 16);
    if start.checked_add(size) != Some(end_offset) {
        return Err(invalid());
    }
    let mut directory = &bytes[start..end_offset];
    for _ in 0..expected {
        let header = directory.get(..HEADER_SIZE).ok_or_else(invalid)?;
        if &header[..4] != b"PK\x01\x02" || le_u32(header, 38) & 0x400 != 0 {
            return Err(invalid());
        }
        let length = HEADER_SIZE + le_u16(header, 28) + le_u16(header, 30) + le_u16(header, 32);
        directory = directory.get(length..).ok_or_else(invalid)?;
    }
    if !directory.is_empty() {
        return Err(invalid());
    }
    Ok(start as u64)
}

fn le_u16(bytes: &[u8], offset: usize) -> usize {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()).into()
}

fn le_u32(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

fn finish(
    parsed: PackageManifest,
    manifest: &[u8],
    signature: &[u8],
    files: BTreeMap<String, Vec<u8>>,
) -> Result<VerifiedPackage, TrustError> {
    if files.len() != parsed.files.len() {
        return Err(TrustError::Package("file count differs from manifest"));
    }
    for entry in &parsed.files {
        let bytes = files
            .get(&entry.path)
            .ok_or(TrustError::Package("missing file"))?;
        if bytes.len() != entry.size {
            return Err(TrustError::SizeMismatch);
        }
        if sha256(bytes) != decode_sha256(&entry.sha256)? {
            return Err(TrustError::DigestMismatch);
        }
        if parsed.runtime_kind() == "wasm" && entry.path.ends_with(".wasm") {
            if !bytes.starts_with(b"\0asm") {
                return Err(TrustError::Package("invalid wasm module header"));
            }
        } else if std::str::from_utf8(bytes).is_err() || bytes.contains(&0) {
            return Err(TrustError::Package("package file is not UTF-8 text"));
        }
    }
    Ok(VerifiedPackage {
        manifest: parsed,
        files,
        manifest_bytes: manifest.to_vec(),
        signature: signature.to_vec(),
    })
}

pub fn is_reparse_point(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn validate_directory(path: &Path) -> Result<(), TrustError> {
    for ancestor in path.ancestors().filter(|item| !item.as_os_str().is_empty()) {
        let metadata = fs::symlink_metadata(ancestor)?;
        if !metadata.is_dir() || is_reparse_point(&metadata) {
            return Err(TrustError::Package("directory is not a plain directory"));
        }
    }
    Ok(())
}

fn create_subdirs(root: &Path, parent: &Path) -> Result<(), TrustError> {
    let mut current = root.to_path_buf();
    for child in parent
        .strip_prefix(root)
        .expect("package parent is within staging")
    {
        validate_directory(&current)?;
        current.push(child);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                validate_directory(&current)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    validate_directory(&current)
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), TrustError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests;
