use super::*;
use zip::{ZipWriter, write::SimpleFileOptions};

const MANIFEST: &[u8] = b"id = 'test'";
const LUA: &[u8] = b"return {}";

fn file(path: &str, bytes: &[u8]) -> PackageFile {
    PackageFile {
        path: path.into(),
        sha256: sha256(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        size: bytes.len(),
    }
}

fn package(extra: impl IntoIterator<Item = PackageFile>) -> PackageManifest {
    PackageManifest {
        schema_version: 1,
        product: "LegionRust".into(),
        id: "test-scanner".into(),
        version: "1.0.0".into(),
        host_version: 2,
        kind: "game_discovery".into(),
        runtime: None,
        trust_tier: "official".into(),
        publisher: "Legion Rust Official".into(),
        key_id: SigningDomain::Plugin.key_id().into(),
        declared_permissions: vec!["game_discovery_read".into()],
        entry: "plugin.lua".into(),
        files: [file("manifest.toml", MANIFEST), file("plugin.lua", LUA)]
            .into_iter()
            .chain(extra)
            .collect(),
    }
}

fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for &(name, content) in entries {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn checks_zip_and_installed_files_against_the_same_manifest() {
    let bytes = serde_json::to_vec(&package([])).unwrap();
    let manifest = parse_manifest(&bytes).unwrap();
    let zip = archive(&[("manifest.toml", MANIFEST), ("plugin.lua", LUA)]);
    let files = unpack(&zip, &manifest).unwrap();
    let mut modified = files.clone();
    modified.get_mut("plugin.lua").unwrap()[0] = b'X';
    assert!(matches!(
        finish(manifest.clone(), &bytes, &[], modified),
        Err(TrustError::DigestMismatch)
    ));
    let verified = finish(manifest, &bytes, &[], files).unwrap();
    assert_eq!(verified.files()["plugin.lua"], LUA);
}

#[test]
fn rejects_invalid_relative_paths_and_ambiguous_names() {
    for path in [
        "/plugin.lua",
        "../plugin.lua",
        "C:/plugin.lua",
        "lib\\plugin.lua",
        "lib/./plugin.lua",
        "lib//plugin.lua",
        "lib./plugin.lua",
        "con.lua",
        "lib/LPT1/test.lua",
        "plugin.exe",
        "PACKAGE.JSON",
        "plugin.lua:stream",
    ] {
        assert!(!is_package_path(path), "{path}");
        let bytes = serde_json::to_vec(&package([file(path, LUA)])).unwrap();
        assert!(parse_manifest(&bytes).is_err());
    }
    let bytes = serde_json::to_vec(&package([file("PLUGIN.LUA", LUA)])).unwrap();
    assert!(parse_manifest(&bytes).is_err());
    let bytes = serde_json::to_vec(&package([
        file("lib.lua/nested.lua", LUA),
        file("lib.lua", LUA),
    ]))
    .unwrap();
    assert!(parse_manifest(&bytes).is_err());
}

#[test]
fn rejects_hidden_entries_special_files_and_size_violations() {
    let manifest = parse_manifest(&serde_json::to_vec(&package([])).unwrap()).unwrap();
    for invalid in ["../plugin.lua", "unexpected.lua"] {
        let zip = archive(&[("manifest.toml", MANIFEST), (invalid, LUA)]);
        assert!(unpack(&zip, &manifest).is_err());
    }
    let zip = archive(&[
        ("manifest.toml", MANIFEST),
        ("plugin.lua", LUA),
        ("hidden.lua", LUA),
    ]);
    assert!(unpack(&zip, &manifest).is_err());
    let zip = archive(&[
        ("manifest.toml", MANIFEST),
        ("plugin.lua", b"longer than expected"),
    ]);
    assert!(unpack(&zip, &manifest).is_err());
    let mut symlink = ZipWriter::new(Cursor::new(Vec::new()));
    symlink
        .start_file("manifest.toml", SimpleFileOptions::default())
        .unwrap();
    symlink.write_all(MANIFEST).unwrap();
    symlink
        .add_symlink("plugin.lua", "other.lua", SimpleFileOptions::default())
        .unwrap();
    assert!(unpack(&symlink.finish().unwrap().into_inner(), &manifest).is_err());

    let mut too_large = file("big.lua", &[]);
    too_large.size = MAX_FILE_SIZE + 1;
    assert!(parse_manifest(&serde_json::to_vec(&package([too_large])).unwrap()).is_err());
    assert!(matches!(
        unpack(&vec![0; MAX_ARCHIVE_SIZE + 1], &manifest),
        Err(TrustError::Limit(_))
    ));
}

#[test]
fn validates_wasm_package_manifest_and_rejects_invalid_runtime() {
    let wasm_bytes = b"\0asm\x01\x00\x00\x00";
    let mut wasm_pkg = package([]);
    wasm_pkg.runtime = Some("wasm".into());
    wasm_pkg.entry = "plugin.wasm".into();
    wasm_pkg.files = vec![
        file("manifest.toml", MANIFEST),
        file("plugin.wasm", wasm_bytes),
    ];
    let bytes = serde_json::to_vec(&wasm_pkg).unwrap();
    let manifest = parse_manifest(&bytes).unwrap();
    assert_eq!(manifest.runtime_kind(), "wasm");
    let zip = archive(&[("manifest.toml", MANIFEST), ("plugin.wasm", wasm_bytes)]);
    let files = unpack(&zip, &manifest).unwrap();
    let verified = finish(manifest, &bytes, &[], files).unwrap();
    assert_eq!(verified.files()["plugin.wasm"], wasm_bytes);

    let mut bad_magic = wasm_pkg.clone();
    bad_magic.files = vec![
        file("manifest.toml", MANIFEST),
        file("plugin.wasm", b"not-wasm"),
    ];
    let bad_bytes = serde_json::to_vec(&bad_magic).unwrap();
    let bad_manifest = parse_manifest(&bad_bytes).unwrap();
    let bad_zip = archive(&[("manifest.toml", MANIFEST), ("plugin.wasm", b"not-wasm")]);
    let bad_files = unpack(&bad_zip, &bad_manifest).unwrap();
    assert!(finish(bad_manifest, &bad_bytes, &[], bad_files).is_err());

    let mut unknown_runtime = package([]);
    unknown_runtime.runtime = Some("python".into());
    assert!(parse_manifest(&serde_json::to_vec(&unknown_runtime).unwrap()).is_err());
}
