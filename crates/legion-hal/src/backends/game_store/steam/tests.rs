use super::*;

#[test]
fn reads_steam_paths_and_only_top_level_app_fields() {
    let paths = library_paths(
        r#""libraryfolders"
        {
            "0" { "path" "C:\\Program Files (x86)\\Steam" "apps" { "594650" "1" } }
            "1" { "path" "D:\\SteamLibrary" }
            "2" "\\\\remote\\steam"
        }"#,
    )
    .unwrap();
    assert_eq!(
        paths,
        [
            PathBuf::from(r"c:\program files (x86)\steam"),
            PathBuf::from(r"d:\steamlibrary"),
        ]
    );

    let manifest = r#""AppState" {
        "appid" "594650"
        "name" "Hunt: Showdown 1896"
        "StateFlags" "4"
        "installdir" "Hunt Showdown 1896"
        "InstalledDepots" { "name" "A misleading name" "appid" "1" }
    }"#;
    assert_eq!(
        installed_app(manifest, HUNT_APP_ID),
        Some(("Hunt: Showdown 1896".into(), "Hunt Showdown 1896".into()))
    );
    assert!(installed_app(manifest, 1).is_none());
    assert!(installed_app(&manifest.replace(r#""4""#, r#""2""#), HUNT_APP_ID).is_none());
    assert!(
        installed_app(
            &manifest.replace("Hunt Showdown 1896", "../other"),
            HUNT_APP_ID
        )
        .is_none()
    );
    assert!(installed_app(&manifest[..manifest.len() - 1], HUNT_APP_ID).is_none());
}

#[test]
fn scan_resolves_hunt_in_a_secondary_library_and_skips_ambiguous_apps() {
    let base =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/steam-discovery-fixture");
    let root = base.join(format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let root = root.canonicalize().unwrap();
    assert!(root.starts_with(base.canonicalize().unwrap()));
    let root = Cleanup(root);
    let client = root.0.join("client");
    let library = root.0.join("secondary");
    let steamapps = library.join("steamapps");
    let hunt = steamapps.join("common/Hunt Showdown 1896");
    let other = steamapps.join("common/Two Copies");
    for directory in [
        client.join("steamapps"),
        hunt.join("bin/win_x64"),
        other.join("bin"),
    ] {
        fs::create_dir_all(directory).unwrap();
    }
    let steam_path = normalize_local(&library.to_string_lossy())
        .unwrap()
        .replace('\\', "\\\\");
    fs::write(
        client.join("steamapps/libraryfolders.vdf"),
        format!(r#""libraryfolders" {{ "1" {{ "path" "{steam_path}" }} }}"#),
    )
    .unwrap();
    for (id, name, folder) in [
        (HUNT_APP_ID, "Hunt: Showdown 1896", "Hunt Showdown 1896"),
        (20, "Two Copies", "Two Copies"),
    ] {
        fs::write(steamapps.join(format!("appmanifest_{id}.acf")),
            format!(r#""AppState" {{ "appid" "{id}" "name" "{name}" "StateFlags" "4" "installdir" "{folder}" }}"#)).unwrap();
    }
    for exe in [
        hunt.join("hunt.exe"),
        hunt.join("bin/win_x64/HuntGame.exe"),
        other.join("Two Copies.exe"),
        other.join("bin/Two Copies.exe"),
    ] {
        File::create(exe).unwrap();
    }

    let games = scan([client], &windows_directory().unwrap());
    assert_eq!(games.len(), 1);
    let game = &games[0];
    assert_eq!(game.display_name, "Hunt: Showdown 1896");
    assert_eq!(game.executable, "huntgame.exe");
    assert_eq!(game.source, GameSource::Steam);
    assert_eq!(
        game.full_path,
        normalize_local(&hunt.join("bin/win_x64/HuntGame.exe").to_string_lossy())
    );
}

#[test]
#[ignore = "read-only scan of the current user's Steam install"]
fn local_steam_scan_reports_eligible_games() {
    let games = discover_steam_games().unwrap();
    for game in games {
        println!(
            "{}: {}",
            game.display_name,
            game.full_path.unwrap_or(game.executable)
        );
    }
}
