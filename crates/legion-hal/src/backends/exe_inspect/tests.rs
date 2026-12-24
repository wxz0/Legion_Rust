use std::{
    collections::HashMap,
    io::Cursor,
    os::windows::fs::symlink_dir,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use super::*;

fn inspect_fixed(path: &Path) -> io::Result<ExecutableProfile> {
    inspect(path, DrivePolicy::FixedOnly)
}

const NT: usize = 0x80;
const OPTIONAL: usize = NT + 24;
const RAW: usize = 0x200;
const SECTION_RVA: u32 = 0x7000;
const NAME_OFFSET: usize = 0x80;

fn put16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn image(pe32_plus: bool, subsystem: u16, import: &str) -> Vec<u8> {
    let mut bytes = vec![0; 2 * RAW];
    let (magic, optional_size, count_offset) = if pe32_plus {
        (0x20b, 240, 108)
    } else {
        (0x10b, 224, 92)
    };
    bytes[..2].copy_from_slice(b"MZ");
    put32(&mut bytes, 0x3c, NT as u32);
    bytes[NT..NT + 4].copy_from_slice(b"PE\0\0");
    put16(&mut bytes, NT + 6, 1);
    put16(&mut bytes, NT + 20, optional_size as u16);
    put16(&mut bytes, NT + 22, 0x0002);
    put16(&mut bytes, OPTIONAL, magic);
    put32(&mut bytes, OPTIONAL + 60, RAW as u32);
    put16(&mut bytes, OPTIONAL + 68, subsystem);
    put32(&mut bytes, OPTIONAL + count_offset, 16);
    put32(&mut bytes, OPTIONAL + count_offset + 12, SECTION_RVA);
    put32(&mut bytes, OPTIONAL + count_offset + 16, 40);
    let section = OPTIONAL + optional_size;
    put32(&mut bytes, section + 8, (2 * RAW) as u32); // Includes a virtual-only tail.
    put32(&mut bytes, section + 12, SECTION_RVA);
    put32(&mut bytes, section + 16, RAW as u32);
    put32(&mut bytes, section + 20, RAW as u32);
    put32(&mut bytes, RAW + 12, SECTION_RVA + NAME_OFFSET as u32);
    bytes[RAW + NAME_OFFSET..RAW + NAME_OFFSET + import.len()].copy_from_slice(import.as_bytes());
    bytes
}

fn parse(bytes: &[u8]) -> io::Result<pe::PeImage> {
    pe::inspect(&mut Cursor::new(bytes), bytes.len() as u64)
}

#[test]
fn reads_gui_pe32_and_console_pe32_plus_imports() {
    let gui = parse(&image(false, 2, "XInput1_4.DLL")).unwrap();
    assert_eq!(gui.subsystem, PeSubsystem::WindowsGui);
    assert_eq!(gui.imports, ["xinput1_4.dll"]);
    let console = parse(&image(true, 3, "libcef.dll")).unwrap();
    assert_eq!(console.subsystem, PeSubsystem::WindowsConsole);
    assert_eq!(console.imports, ["libcef.dll"]);
}

#[test]
fn rejects_truncated_or_out_of_budget_headers_and_dlls() {
    let mut bytes = image(true, 2, "xinput1_4.dll");
    for len in [0, 2, 0x3f, NT + 4, OPTIONAL + 68, OPTIONAL + 240 + 39] {
        assert!(parse(&bytes[..len]).is_err(), "length {len}");
    }
    put16(&mut bytes, NT + 22, 0x2002);
    assert!(parse(&bytes).is_err());
    put16(&mut bytes, NT + 22, 0x0002);
    put32(&mut bytes, 0x3c, u32::MAX);
    assert!(parse(&bytes).is_err());
    let relocate = |shift: usize| {
        let mut padded = vec![0; bytes.len() + shift];
        padded[..64].copy_from_slice(&bytes[..64]);
        padded[NT + shift..].copy_from_slice(&bytes[NT..]);
        put32(&mut padded, 0x3c, (NT + shift) as u32);
        put32(&mut padded, OPTIONAL + shift + 60, (RAW + shift) as u32);
        put32(
            &mut padded,
            OPTIONAL + shift + 240 + 20,
            (RAW + shift) as u32,
        );
        padded
    };
    let padded = parse(&relocate(8192)).unwrap();
    assert_eq!(padded.subsystem, PeSubsystem::WindowsGui);
    assert_eq!(padded.imports, ["xinput1_4.dll"]);
    assert!(parse(&relocate(16 * 1024)).is_err());
}

#[test]
fn rejects_unmapped_or_unterminated_names_without_losing_the_subsystem() {
    let mut bytes = image(false, 2, "xinput1_4.dll");
    put32(&mut bytes, RAW + 12, SECTION_RVA + RAW as u32);
    assert!(parse(&bytes).unwrap().imports.is_empty());
    put32(&mut bytes, RAW + 12, SECTION_RVA + NAME_OFFSET as u32);
    bytes[RAW + NAME_OFFSET..].fill(b'X');
    assert!(parse(&bytes).unwrap().imports.is_empty());
    let mut bytes = image(false, 2, "xinput1_4.dll");
    put32(&mut bytes, OPTIONAL + 108, 20);
    let parsed = parse(&bytes).unwrap();
    assert_eq!(parsed.imports, ["xinput1_4.dll"]);
    assert_eq!(parsed.subsystem, PeSubsystem::WindowsGui);
}

#[test]
fn preserves_valid_imports_across_bad_entries_and_the_descriptor_limit() {
    let count = 260;
    let names_at = count * 20;
    let section_len = names_at + count * 32;
    let mut bytes = image(false, 2, "xinput1_4.dll");
    bytes.resize(RAW + section_len, 0);
    bytes[RAW..].fill(0);
    put32(&mut bytes, OPTIONAL + 108, names_at as u32);
    put32(&mut bytes, OPTIONAL + 224 + 8, section_len as u32);
    put32(&mut bytes, OPTIONAL + 224 + 16, section_len as u32);
    for index in 0..count {
        let offset = names_at + index * 32;
        let rva = if index == 1 {
            u32::MAX
        } else {
            SECTION_RVA + offset as u32
        };
        put32(&mut bytes, RAW + index * 20 + 12, rva);
        let name = format!("module{index:03}.dll");
        bytes[RAW + offset..RAW + offset + name.len()].copy_from_slice(name.as_bytes());
    }
    let imports = parse(&bytes).unwrap().imports;
    assert_eq!(imports.len(), 255);
    assert!(imports.iter().any(|name| name == "module000.dll"));
    assert!(imports.iter().any(|name| name == "module002.dll"));
    assert!(imports.iter().any(|name| name == "module255.dll"));
    assert!(!imports.iter().any(|name| name == "module256.dll"));
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".exe-inspect-{}-{nonce}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn separates_desktop_and_graphics_imports_from_game_signals() {
    let fixture = Fixture::new();
    let exe = fixture.0.join("Example.exe");
    fs::write(&exe, image(true, 3, "libcef.dll")).unwrap();
    let profile = inspect_fixed(&exe).unwrap();
    assert!(profile.is_console());
    assert!(profile.has_desktop_framework);
    assert!(!profile.has_game_engine_or_middleware);

    fs::write(&exe, image(false, 2, "d3d11.dll")).unwrap();
    let profile = inspect_fixed(&exe).unwrap();
    assert_eq!(profile.subsystem, Some(PeSubsystem::WindowsGui));
    assert!(!profile.has_game_engine_or_middleware);
    assert!(!profile.has_desktop_framework);

    for name in [
        "webview2loader.dll",
        "wpfgfx_v0400.dll",
        "Microsoft.WindowsAppRuntime.dll",
    ] {
        fs::write(&exe, image(true, 2, name)).unwrap();
        let profile = inspect_fixed(&exe).unwrap();
        assert!(profile.has_desktop_framework, "{name}");
        assert!(!profile.has_game_engine_or_middleware, "{name}");
    }
    for name in [
        "steam_api64.dll",
        "EOSSDK-Win64-Shipping.dll",
        "Galaxy64.dll",
        "rail_api64.dll",
    ] {
        fs::write(&exe, image(true, 2, name)).unwrap();
        let profile = inspect_fixed(&exe).unwrap();
        assert_eq!(profile.imports, [name.to_ascii_lowercase()]);
        assert!(!profile.has_game_engine_or_middleware, "{name}");
    }
}

#[test]
fn nearby_signals_stay_with_the_executables_runtime_layout() {
    let fixture = Fixture::new();
    let tool = fixture.0.join("SomeTool.exe");
    fs::write(&tool, image(true, 2, "d3d11.dll")).unwrap();
    fs::create_dir(fixture.0.join("HollowKnight")).unwrap();
    fs::write(fixture.0.join(r"HollowKnight\UnityPlayer.dll"), []).unwrap();
    fs::write(fixture.0.join("OtherGame-Win64-Shipping.exe"), []).unwrap();
    fs::create_dir(fixture.0.join("OtherGame_Data")).unwrap();
    assert!(!inspect_fixed(&tool).unwrap().has_game_engine);

    fs::create_dir_all(fixture.0.join(r"bin\nested")).unwrap();
    fs::write(fixture.0.join(r"bin\nested\UnityPlayer.dll"), []).unwrap();
    assert!(!inspect_fixed(&tool).unwrap().has_game_engine);
    fs::write(fixture.0.join(r"bin\UnityPlayer.dll"), []).unwrap();
    assert!(inspect_fixed(&tool).unwrap().has_game_engine);

    let legacy = fixture.0.join("LegacyGame");
    fs::create_dir_all(legacy.join("LeGaCy_dAtA")).unwrap();
    let old_unity = legacy.join("Legacy.exe");
    fs::write(&old_unity, image(false, 2, "d3d9.dll")).unwrap();
    assert!(inspect_fixed(&old_unity).unwrap().has_game_engine);
}

#[test]
fn nearby_signals_follow_binary_ancestors_without_searching_a_shared_parent() {
    let fixture = Fixture::new();
    for (subpath, directories, marker, expected) in [
        (
            r"Unreal\Binaries\Win64\Game.exe",
            &[r"Unreal\Engine"][..],
            None,
            true,
        ),
        (
            r"UnrealPacked\Project\Binaries\Win64\Game.exe",
            &[r"UnrealPacked\Engine", r"UnrealPacked\Project\Content"][..],
            None,
            true,
        ),
        (
            r"REGame\bin\x64\Game.exe",
            &[][..],
            Some(r"REGame\re_chunk_000.pak"),
            true,
        ),
        (
            r"Source\bin\x64\Game.exe",
            &[][..],
            Some(r"Source\engine2.dll"),
            true,
        ),
        (
            r"Tool\support\Tool.exe",
            &[][..],
            Some(r"Tool\UnityPlayer.dll"),
            false,
        ),
        (
            r"Tool2\bin\Tool.exe",
            &[][..],
            Some("UnityPlayer.dll"),
            false,
        ),
        (
            r"TooFar\bin\x64\win64\Game.exe",
            &[][..],
            Some(r"TooFar\re_chunk_000.pak"),
            false,
        ),
    ] {
        let exe = fixture.0.join(subpath);
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        for directory in directories {
            fs::create_dir_all(fixture.0.join(directory)).unwrap();
        }
        if let Some(marker) = marker {
            fs::write(fixture.0.join(marker), []).unwrap();
        }
        fs::write(&exe, image(true, 2, "d3d11.dll")).unwrap();
        assert_eq!(
            inspect_fixed(&exe).unwrap().has_game_engine,
            expected,
            "{subpath}"
        );
    }
}

#[test]
fn only_approved_library_policy_allows_removable_drives() {
    use windows_sys::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_REMOTE};

    assert!(DrivePolicy::FixedOnly.allows(DRIVE_FIXED));
    assert!(DrivePolicy::FixedOrRemovable.allows(DRIVE_FIXED));
    assert!(!DrivePolicy::FixedOnly.allows(DRIVE_REMOVABLE));
    assert!(DrivePolicy::FixedOrRemovable.allows(DRIVE_REMOVABLE));
    for drive in [DRIVE_REMOTE, DRIVE_CDROM] {
        assert!(!DrivePolicy::FixedOnly.allows(drive));
        assert!(!DrivePolicy::FixedOrRemovable.allows(drive));
    }
}

#[test]
fn directory_budget_is_shared_and_reparse_points_are_ignored() {
    let fixture = Fixture::new();
    let exe = fixture.0.join("Example.exe");
    fs::write(&exe, image(true, 2, "d3d11.dll")).unwrap();
    let target = Fixture::new();
    fs::write(target.0.join("UnityPlayer.dll"), []).unwrap();
    let link = fixture.0.join("Example_Data");
    match symlink_dir(&target.0, &link) {
        Ok(()) => {
            assert!(!inspect_fixed(&exe).unwrap().has_game_engine);
            fs::write(target.0.join("Linked.exe"), image(true, 2, "xinput1_4.dll")).unwrap();
            assert!(inspect_fixed(&link.join("Linked.exe")).is_err());
        }
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                || error.raw_os_error() == Some(1314) => {}
        Err(error) => panic!("unexpected symlink error: {error}"),
    }
    let first = fixture.0.join("first");
    let second = fixture.0.join("second");
    fs::create_dir(&first).unwrap();
    fs::create_dir(&second).unwrap();
    for index in 0..MAX_NEARBY_ENTRIES {
        fs::write(first.join(format!("{index}.bin")), []).unwrap();
    }
    fs::write(second.join("UnityPlayer.dll"), []).unwrap();
    let mut signals = FileSignals::default();
    let mut budget = MAX_NEARBY_ENTRIES;
    signals.inspect_directory(&first, "Example", "Example_Data", &mut budget, None);
    assert_eq!(budget, 0);
    signals.inspect_directory(&second, "Example", "Example_Data", &mut budget, None);
    assert!(!signals.engine);
}

#[test]
fn cache_refreshes_directory_signals_and_detects_image_changes() {
    let fixture = Fixture::new();
    let exe = fixture.0.join("Example.exe");
    fs::write(&exe, image(true, 2, "d3d11.dll")).unwrap();
    let exe = exe.to_str().unwrap();
    let windows = game_store::windows_directory().unwrap();
    let canonical_windows = game_store::canonical_windows_directory(&windows).unwrap();
    let mut cache = HashMap::new();
    let read_cached = |cache: &mut HashMap<_, _>| {
        OpenedExecutable::open(exe, &windows, &canonical_windows, DrivePolicy::FixedOnly)
            .unwrap()
            .cached_profile(cache.entry(exe.to_owned()))
            .unwrap()
            .clone()
    };
    let before = read_cached(&mut cache);
    assert_eq!(before.imports, ["d3d11.dll"]);
    assert!(!before.has_game_engine);
    fs::write(fixture.0.join("GodotSharp.dll"), []).unwrap();
    let after = read_cached(&mut cache);
    assert_eq!(after.imports, before.imports);
    assert!(after.has_game_engine);

    let mut replacement = image(true, 3, "xinput1_4.dll");
    replacement.push(0);
    fs::write(exe, replacement).unwrap();
    let updated = read_cached(&mut cache);
    assert_eq!(updated.imports, ["xinput1_4.dll"]);
    assert!(updated.is_console());
    assert!(!updated.has_game_engine);
    assert!(!read_cached(&mut cache).has_game_engine);
}
