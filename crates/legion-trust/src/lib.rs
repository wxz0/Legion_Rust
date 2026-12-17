//! Offline validation for signed Legion Rust releases and plugin packages.

mod package;
#[cfg(windows)]
mod windows_path;
#[cfg(windows)]
pub use windows_path::lock_path;

pub use package::{
    MAX_ARCHIVE_SIZE, MAX_FILE_SIZE, MAX_FILES, MAX_UNPACKED_SIZE, MAX_WASM_ARCHIVE_SIZE,
    MAX_WASM_FILE_SIZE, MAX_WASM_UNPACKED_SIZE, PackageFile, PackageManifest, VerifiedPackage,
    is_package_path, is_package_path_for_runtime, is_plugin_id, is_reparse_point,
    max_archive_size_for_runtime, max_file_size_for_runtime, max_unpacked_size_for_runtime,
    read_archive, verify_package,
};
pub use semver::Version;

use std::{cmp::Ordering, io::Read};

use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("unexpected signing key: {0}")]
    KeyId(String),
    #[error("release build has no valid public key configured for {0}")]
    MissingKey(&'static str),
    #[error("invalid Ed25519 signature")]
    Signature,
    #[error("invalid SHA-256 digest")]
    InvalidDigest,
    #[error("SHA-256 digest does not match")]
    DigestMismatch,
    #[error("content size does not match")]
    SizeMismatch,
    #[error("invalid version: {0}")]
    Version(#[from] semver::Error),
    #[error("candidate version must be newer than the installed version")]
    Downgrade,
    #[error("download URL does not match the allowed GitHub path")]
    Url,
    #[error("invalid package: {0}")]
    Package(&'static str),
    #[error("package limit exceeded: {0}")]
    Limit(&'static str),
    #[error("invalid package manifest")]
    Manifest(#[from] serde_json::Error),
    #[error("could not read ZIP file")]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningDomain {
    Release,
    Plugin,
}

impl SigningDomain {
    pub const fn key_id(self) -> &'static str {
        match self {
            Self::Release => "release-key-1",
            Self::Plugin => "plugin-key-1",
        }
    }

    fn public_key(self) -> Result<[u8; 32], TrustError> {
        // Public keys are embedded at compile time. Without owner-supplied keys, verification
        // fails closed in every profile. Test keys have no production call path.
        match self {
            Self::Release => option_env!("LEGION_RELEASE_PUBLIC_KEY"),
            Self::Plugin => option_env!("LEGION_PLUGIN_PUBLIC_KEY"),
        }
        .and_then(|value| decode_sha256(value).ok())
        .ok_or(TrustError::MissingKey(self.key_id()))
    }

    pub fn verify(self, key_id: &str, payload: &[u8], signature: &[u8]) -> Result<(), TrustError> {
        self.require_key_id(key_id)?;
        verify_signature(&self.public_key()?, payload, signature)
    }

    fn require_key_id(self, key_id: &str) -> Result<(), TrustError> {
        if key_id != self.key_id() {
            return Err(TrustError::KeyId(key_id.into()));
        }
        Ok(())
    }
}

fn verify_signature(
    public_key: &[u8; 32],
    payload: &[u8],
    signature: &[u8],
) -> Result<(), TrustError> {
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| TrustError::Signature)?;
    let signature = Signature::from_slice(signature).map_err(|_| TrustError::Signature)?;
    key.verify_strict(payload, &signature)
        .map_err(|_| TrustError::Signature)
}

pub fn decode_sha256(hex: &str) -> Result<[u8; 32], TrustError> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(TrustError::InvalidDigest);
    }
    let mut digest = [0; 32];
    for (byte, pair) in digest.iter_mut().zip(bytes.as_chunks::<2>().0) {
        let digit = |ch: u8| (ch as char).to_digit(16).unwrap() as u8;
        *byte = (digit(pair[0]) << 4) | digit(pair[1]);
    }
    Ok(digest)
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn verify_sha256(
    mut reader: impl Read,
    expected_size: u64,
    expected_hash: &str,
) -> Result<(), TrustError> {
    let expected = decode_sha256(expected_hash)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    let mut remaining = expected_size;
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        remaining = remaining
            .checked_sub(count as u64)
            .ok_or(TrustError::SizeMismatch)?;
        hasher.update(&buffer[..count]);
    }
    if remaining != 0 {
        return Err(TrustError::SizeMismatch);
    }
    let actual: [u8; 32] = hasher.finalize().into();
    if actual != expected {
        return Err(TrustError::DigestMismatch);
    }
    Ok(())
}

pub fn require_newer(candidate: &str, installed: &str) -> Result<Version, TrustError> {
    let candidate = Version::parse(candidate)?;
    if candidate.cmp_precedence(&Version::parse(installed)?) != Ordering::Greater {
        return Err(TrustError::Downgrade);
    }
    Ok(candidate)
}

/// Validate canonical download URLs before making an initial request. Callers supply a
/// product-controlled repository and suffix prefix such as `releases/download/catalog/`.
pub fn validate_github_url(url: &str, repo: &str, prefix: &str) -> Result<(), TrustError> {
    let path = url
        .strip_prefix("https://github.com/")
        .ok_or(TrustError::Url)?;
    let suffix = path
        .strip_prefix(repo)
        .and_then(|tail| tail.strip_prefix('/'))
        .and_then(|tail| tail.strip_prefix(prefix))
        .ok_or(TrustError::Url)?;
    let valid_path = |value: &str| {
        value.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.' | b'+'))
        })
    };
    if repo.split('/').count() != 2
        || !prefix.ends_with('/')
        || suffix.is_empty()
        || !valid_path(path)
    {
        return Err(TrustError::Url);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
