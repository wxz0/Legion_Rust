use ed25519_dalek::{Signer, SigningKey};

use super::*;

#[test]
fn strict_signature_covers_the_original_bytes() {
    let signer = SigningKey::from_bytes(&[23; 32]);
    let public = signer.verifying_key().to_bytes();
    let payload = b"{\"version\":\"1.0.0\"}";
    let signature = signer.sign(payload).to_bytes();
    verify_signature(&public, payload, &signature).unwrap();
    assert!(verify_signature(&public, b"{ \"version\":\"1.0.0\"}", &signature).is_err());
    assert!(verify_signature(&public, payload, &[0; 64]).is_err());
    assert!(verify_signature(&public, payload, &signature[..63]).is_err());
    assert!(matches!(
        SigningDomain::Release.verify(SigningDomain::Plugin.key_id(), payload, &signature),
        Err(TrustError::KeyId(_))
    ));
}

#[test]
fn sha256_checks_exact_size_and_contents() {
    let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    verify_sha256(&b"abc"[..], 3, hash).unwrap();
    assert!(matches!(
        verify_sha256(&b"ab"[..], 3, hash),
        Err(TrustError::SizeMismatch)
    ));
    assert!(matches!(
        verify_sha256(&b"abc!"[..], 3, hash),
        Err(TrustError::SizeMismatch)
    ));
    assert!(matches!(
        verify_sha256(&b"abd"[..], 3, hash),
        Err(TrustError::DigestMismatch)
    ));
}

#[test]
fn requires_strictly_greater_semver_precedence() {
    require_newer("1.0.0", "1.0.0-rc.1").unwrap();
    assert!(require_newer("1.0.0+new", "1.0.0+old").is_err());
    assert!(require_newer("1.0.0-rc.1", "1.0.0").is_err());
    assert!(require_newer("01.0.0", "1.0.0").is_err());
}

#[test]
fn github_downloads_require_the_canonical_repository_and_path() {
    let repo = "owner/plugins";
    let prefix = "releases/download/catalog/";
    validate_github_url(
        "https://github.com/owner/plugins/releases/download/catalog/catalog.json",
        repo,
        prefix,
    )
    .unwrap();
    for url in [
        "http://github.com/owner/plugins/releases/download/catalog/catalog.json",
        "https://github.com.example.org/owner/plugins/releases/download/catalog/catalog.json",
        "https://github.com@elsewhere.org/owner/plugins/releases/download/catalog/catalog.json",
        "https://github.com/owner/plugins-extra/releases/download/catalog/catalog.json",
        "https://github.com/owner/plugins/releases/download/catalogue/catalog.json",
        "https://github.com/owner/plugins/releases/download/catalog/../catalog.json",
        "https://github.com/owner/plugins/releases/download/catalog/%2e%2e/catalog.json",
        "https://github.com/owner/plugins/releases/download/catalog/catalog.json?query=1",
    ] {
        assert!(validate_github_url(url, repo, prefix).is_err(), "{url}");
    }
}
