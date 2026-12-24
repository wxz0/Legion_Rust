use super::*;

#[derive(Default)]
struct Fixture {
    allow_external: bool,
    requested: Vec<String>,
    candidates: Vec<(String, String, String)>,
    verified: Vec<bool>,
    exclusions: Vec<String>,
    registry_entries: Vec<RegistrySubkey>,
    storage: BTreeMap<String, serde_json::Value>,
}

impl Host for Fixture {
    fn roots(&mut self) -> io::Result<Vec<String>> {
        Ok(vec!["C:/Games/GOG".into()])
    }

    fn approve_root(&mut self, path: &str) -> io::Result<bool> {
        self.requested.push(path.into());
        Ok(self.allow_external)
    }

    fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
        Ok(match path {
            "C:/Games/GOG/cyberpunk.json" => Some(
                r#"{"name":"Cyberpunk 2077","gameId":"1423049311","exe":"bin/x64/Cyberpunk2077.exe"}"#
                    .into(),
            ),
            "C:/Games/GOG/meta.xml" => {
                Some(r#"<game id="99"><title>Witcher 3</title><exe>bin/witcher3.exe</exe></game>"#.into())
            }
            _ => None,
        })
    }

    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>> {
        Ok(if directory == "C:/Games/GOG" {
            vec!["cyberpunk.json".into(), "meta.xml".into()]
        } else {
            Vec::new()
        })
    }

    fn enum_registry(
        &mut self,
        _hive: RegistryHive,
        _path: &str,
        _values: &[String],
        _wow64: RegistryWow64,
    ) -> io::Result<Vec<RegistrySubkey>> {
        Ok(self.registry_entries.clone())
    }

    fn storage_get(&mut self, key: &str) -> Option<serde_json::Value> {
        self.storage.get(key).cloned()
    }

    fn storage_keys(&mut self) -> Vec<String> {
        self.storage.keys().cloned().collect()
    }

    fn candidate(
        &mut self,
        path: &str,
        title: &str,
        platform_id: Option<&str>,
        verified: bool,
    ) -> io::Result<bool> {
        self.candidates.push((
            path.into(),
            title.into(),
            platform_id.unwrap_or_default().into(),
        ));
        self.verified.push(verified);
        Ok(true)
    }

    fn exclude(&mut self, path: &str) -> io::Result<bool> {
        if !path.starts_with("C:/Games/GOG/") {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "exclusion path is not approved",
            ));
        }
        self.exclusions.push(path.into());
        Ok(true)
    }
}

fn runtime_package() -> Files {
    Files::from([
        (
            "manifest.toml".into(),
            r#"id = "test-scanner"
name = "测试扫描插件"
version = "2.0.0"
host_version = 3
kind = "game_discovery"
trust_tier = "official"
permissions = ["game_discovery_read"]

[[providers]]
id = "gog"
label = "GOG Galaxy"
default_enabled = true
file_extensions = ["json", "xml"]
well_known_roots = ["%ProgramData%\\GOG.com\\Galaxy"]
registry_enum_hints = [
  { hive = "HKLM", path = "SOFTWARE\\WOW6432Node\\GOG.com\\Games", values = ["path", "exe", "gameName"], wow64 = "view32" }
]
"#
            .as_bytes()
            .to_vec(),
        ),
        ("plugin.lua".into(), b"return function() end".to_vec()),
    ])
}

#[test]
fn discovery_vm_has_no_unrestricted_io_and_enforces_instruction_budget() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        br#"return function()
        assert(io == nil and os == nil and loadfile == nil and string.dump == nil)
        assert(legion.set_performance == nil and legion.set_conservation == nil)
        while true do end
    end"#
            .to_vec(),
    );
    let script = Script::from_files(files, "plugin.lua").unwrap();
    let error = script.run("gog", &mut Fixture::default()).unwrap_err();
    assert!(error.to_string().contains("instruction budget"));
}

#[test]
fn candidate_accepts_legacy_calls_and_explicit_verification() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        br#"return function()
            assert(legion.candidate("C:/Games/GOG/one.exe", "One"))
            assert(legion.candidate("C:/Games/GOG/two.exe", "Two", "42"))
            assert(legion.candidate("C:/Games/GOG/three.exe", "Three", nil, { verified = true }))
            assert(legion.candidate("C:/Games/GOG/four.exe", "Four", "43", { verified = false }))
            assert(legion.candidate("C:/Games/GOG/five.exe", "Five", "44", { unused = true }))
        end"#
            .to_vec(),
    );
    let script = Script::from_files_auto(files).unwrap();
    let mut fixture = Fixture::default();
    script.run("gog", &mut fixture).unwrap();
    assert_eq!(fixture.verified, [false, false, true, false, false]);
    let ids: Vec<_> = fixture
        .candidates
        .iter()
        .map(|(_, _, id)| id.as_str())
        .collect();
    assert_eq!(ids, ["", "42", "", "43", "44"]);
}

#[test]
fn candidate_rejects_a_non_boolean_verification_value() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        br#"return function()
            legion.candidate("C:/Games/GOG/game.exe", "Game", nil, { verified = "false" })
        end"#
            .to_vec(),
    );
    let script = Script::from_files_auto(files).unwrap();
    let mut fixture = Fixture::default();
    let error = script.run("gog", &mut fixture).unwrap_err();
    assert!(error.to_string().contains("must be a boolean"));
    assert!(fixture.candidates.is_empty());
}

#[test]
fn exclusion_uses_the_hosts_path_grants() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        br#"return function()
            assert(legion.exclude("C:/Games/GOG/tools"))
            legion.exclude("C:/Other/tools")
        end"#
            .to_vec(),
    );
    let script = Script::from_files_auto(files).unwrap();
    let mut fixture = Fixture::default();
    let error = script.run("gog", &mut fixture).unwrap_err();
    assert!(error.to_string().contains("exclusion path is not approved"));
    assert_eq!(fixture.exclusions, ["C:/Games/GOG/tools"]);
    assert!(!EmptyHost.exclude("C:/Games/GOG/tools").unwrap());
}

#[test]
fn custom_provider_runs_with_registry_parse_json_xml_and_ui_exports() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        r#"return {
            discover = function(provider_id)
                assert(provider_id == "gog")
                local prefix = legion.storage.get("title_prefix") or ""
                local entries = legion.registry.enum_subkeys(
                    "HKLM",
                    "SOFTWARE\\WOW6432Node\\GOG.com\\Games",
                    { "path", "exe", "gameName" },
                    "view32"
                )
                for _, entry in ipairs(entries) do
                    local dir = entry.values.path
                    if dir and legion.approve_root(dir) then
                        legion.candidate(entry.values.exe, prefix .. entry.values.gameName, entry.name)
                    end
                end
                for _, root in ipairs(legion.roots()) do
                    local meta = legion.parse.json(legion.read_text(root .. "/cyberpunk.json"))
                    legion.candidate(root .. "/" .. meta.exe, prefix .. meta.name, meta.gameId)
                    local doc = legion.parse.xml(legion.read_text(root .. "/meta.xml"))
                    local title, exe
                    for _, child in ipairs(doc.children) do
                        if child.tag == "title" then title = child.text end
                        if child.tag == "exe" then exe = child.text end
                    end
                    legion.candidate(root .. "/" .. exe, prefix .. title, doc.attrs.id)
                end
            end,
            render_ui = function(_state)
                return {
                    id = "settings",
                    slot = "game_scheduler.discovery",
                    title = "GOG 扫描配置",
                    controls = {
                        { kind = "input", id = "prefix", label = "标题前缀", value = legion.storage.get("title_prefix") or "" }
                    }
                }
            end,
            on_ui_action = function(control_id, value)
                if control_id == "prefix" then
                    legion.storage.set("title_prefix", value)
                end
            end,
        }"#
        .as_bytes()
        .to_vec(),
    );
    let package = crate::PluginPackage::from_files(&files, None).unwrap();
    assert!(package.has_discovery());
    assert!(package.has_runtime());
    assert_eq!(
        package.manifest.effective_ui_slots(),
        vec![UiSlot::GameSchedulerDiscovery]
    );

    let mut fixture = Fixture {
        allow_external: true,
        registry_entries: vec![RegistrySubkey {
            name: "1207658924".into(),
            values: BTreeMap::from([
                ("path".into(), r"D:\GOG\Baldur".into()),
                ("exe".into(), r"D:\GOG\Baldur\bg3.exe".into()),
                ("gameName".into(), "Baldur's Gate 3".into()),
            ]),
        }],
        storage: BTreeMap::from([("title_prefix".into(), serde_json::json!("[GOG] "))]),
        ..Fixture::default()
    };
    package.run_discovery("gog", &mut fixture).unwrap();
    assert_eq!(fixture.requested, [r"D:\GOG\Baldur"]);
    assert_eq!(
        fixture.candidates,
        [
            (
                r"D:\GOG\Baldur\bg3.exe".into(),
                "[GOG] Baldur's Gate 3".into(),
                "1207658924".into(),
            ),
            (
                "C:/Games/GOG/bin/x64/Cyberpunk2077.exe".into(),
                "[GOG] Cyberpunk 2077".into(),
                "1423049311".into(),
            ),
            (
                "C:/Games/GOG/bin/witcher3.exe".into(),
                "[GOG] Witcher 3".into(),
                "99".into(),
            ),
        ]
    );
}

#[test]
fn rejects_host_v2_and_sensitive_registry_hints_in_manifest() {
    let mut v2 = runtime_package();
    let manifest = String::from_utf8(v2["manifest.toml"].clone())
        .unwrap()
        .replace("host_version = 3", "host_version = 2");
    v2.insert("manifest.toml".into(), manifest.into_bytes());
    assert!(Script::from_files_auto(v2).is_err());

    let mut sensitive = runtime_package();
    let bad = String::from_utf8(sensitive["manifest.toml"].clone())
        .unwrap()
        .replace(
            r"SOFTWARE\\WOW6432Node\\GOG.com\\Games",
            r"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run",
        );
    sensitive.insert("manifest.toml".into(), bad.into_bytes());
    assert!(Script::from_files_auto(sensitive).is_err());
}

#[test]
fn discovery_storage_rejects_writes() {
    let mut files = runtime_package();
    files.insert(
        "plugin.lua".into(),
        br#"return function() legion.storage.set("k", "v") end"#.to_vec(),
    );
    let script = Script::from_files_auto(files).unwrap();
    let err = script.run("gog", &mut Fixture::default()).unwrap_err();
    assert!(err.to_string().contains("not permitted"));
}

#[test]
fn discovery_runtime_defaults_to_lua_slot_and_reserves_wasm() {
    let lua_script = Script::from_files_auto(runtime_package()).unwrap();
    let runtime: &dyn DiscoveryRuntime = &lua_script;
    assert_eq!(runtime.manifest().runtime, RuntimeKind::Lua);
    assert_eq!(runtime.manifest().entry_path(), "plugin.lua");
    assert_eq!(
        runtime.manifest().effective_ui_slots(),
        vec![UiSlot::GameSchedulerDiscovery]
    );

    let mut wasm_files = Files::new();
    wasm_files.insert(
        "manifest.toml".into(),
        br#"id = "wasm-scanner"
version = "2.0.0"
host_version = 3
kind = "game_discovery"
runtime = "wasm"
trust_tier = "official"
permissions = ["game_discovery_read"]
ui_slots = ["game_scheduler.discovery"]

[[providers]]
id = "gog"
label = "GOG Galaxy"
"#
        .to_vec(),
    );
    wasm_files.insert("plugin.wasm".into(), b"\0asm\x01\x00\x00\x00".to_vec());
    let wasm_script = Script::from_files_auto(wasm_files).unwrap();
    assert_eq!(wasm_script.manifest().runtime, RuntimeKind::Wasm);
    assert_eq!(wasm_script.manifest().entry_path(), "plugin.wasm");
    assert!(matches!(
        wasm_script.validate(),
        Err(PluginError::UnsupportedRuntime("wasm"))
    ));
}

#[test]
#[ignore = "opt-in fixture test when LEGION_SCANNER_FIXTURE_DIR is set"]
fn external_scanner_fixture_validates_and_parses_all_providers() {
    let dir = std::path::PathBuf::from(
        std::env::var("LEGION_SCANNER_FIXTURE_DIR")
            .expect("set LEGION_SCANNER_FIXTURE_DIR to game-library-scanner path"),
    );
    // Mirror `scripts/registry.ps1`'s `Get-PluginFiles`: stage package files excluding `tests/` and `CHANGELOG.md`.
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let staged_path =
        std::env::temp_dir().join(format!("legion-scanner-fixture-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staged_path);
    std::fs::create_dir_all(&staged_path).unwrap();
    let staged = TempDir(staged_path);
    fn copy_package_files(
        base: &std::path::Path,
        current: &std::path::Path,
        dest: &std::path::Path,
    ) {
        for entry in std::fs::read_dir(current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap();
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str == "tests" || rel_str.starts_with("tests/") || rel_str == "CHANGELOG.md" {
                continue;
            }
            let target = dest.join(rel);
            if entry.file_type().unwrap().is_dir() {
                std::fs::create_dir_all(&target).unwrap();
                copy_package_files(base, &path, dest);
            } else {
                std::fs::copy(&path, &target).unwrap();
            }
        }
    }
    copy_package_files(&dir, &dir, &staged.0);

    let manifest = crate::PluginPackage::validate_directory(&staged.0).unwrap();
    assert_eq!(manifest.id, "game-library-scanner");
    assert_eq!(manifest.host_version, HOST_VERSION);
    assert_eq!(
        manifest
            .providers
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        vec!["steam", "epic", "ea", "ubisoft", "wegame", "custom_dir"]
    );

    let files = local::read_package(&staged.0).unwrap().contents;
    let package = crate::PluginPackage::from_files(&files, None).unwrap();
    assert!(package.has_discovery());
    assert!(package.has_runtime());

    let epic_item = std::fs::read_to_string(dir.join("tests/epic.item")).unwrap();
    let ea_xml = std::fs::read_to_string(dir.join("tests/installerdata.xml")).unwrap();
    let wegame_identify = std::fs::read_to_string(dir.join("tests/wegame-identify.json")).unwrap();
    let ubisoft_json: Vec<serde_json::Value> = serde_json::from_str(
        &std::fs::read_to_string(dir.join("tests/ubisoft-installs.json")).unwrap(),
    )
    .unwrap();

    struct ScannerFixture {
        roots: Vec<String>,
        files: BTreeMap<String, Vec<String>>,
        texts: BTreeMap<String, String>,
        reg_strings: BTreeMap<String, String>,
        reg_subkeys: Vec<RegistrySubkey>,
        storage: BTreeMap<String, serde_json::Value>,
        candidates: Vec<(String, String, String, bool)>,
        errors: Vec<(String, String)>,
    }

    impl Host for ScannerFixture {
        fn roots(&mut self) -> io::Result<Vec<String>> {
            Ok(self.roots.clone())
        }
        fn approve_root(&mut self, _path: &str) -> io::Result<bool> {
            Ok(true)
        }
        fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
            Ok(self.texts.get(&path.replace('\\', "/")).cloned())
        }
        fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>> {
            Ok(self
                .files
                .get(&directory.replace('\\', "/"))
                .cloned()
                .unwrap_or_default())
        }
        fn read_registry(
            &mut self,
            hive: RegistryHive,
            path: &str,
            value: &str,
            _wow64: RegistryWow64,
        ) -> io::Result<Option<String>> {
            let key = format!("{}:{}:{}", hive.as_str(), path.to_ascii_lowercase(), value);
            Ok(self.reg_strings.get(&key).cloned())
        }
        fn enum_registry(
            &mut self,
            _hive: RegistryHive,
            _path: &str,
            _values: &[String],
            _wow64: RegistryWow64,
        ) -> io::Result<Vec<RegistrySubkey>> {
            Ok(self.reg_subkeys.clone())
        }
        fn storage_get(&mut self, key: &str) -> Option<serde_json::Value> {
            self.storage.get(key).cloned()
        }
        fn storage_keys(&mut self) -> Vec<String> {
            self.storage.keys().cloned().collect()
        }
        fn metadata_error(&mut self, path: &str, message: &str) {
            self.errors.push((path.into(), message.into()));
        }
        fn candidate(
            &mut self,
            path: &str,
            title: &str,
            platform_id: Option<&str>,
            verified: bool,
        ) -> io::Result<bool> {
            self.candidates.push((
                path.replace('\\', "/"),
                title.into(),
                platform_id.unwrap_or_default().into(),
                verified,
            ));
            Ok(true)
        }
    }

    // 1. Steam via HKCU registry + libraryfolders.vdf + Hunt: Showdown 594650
    let mut steam_host = ScannerFixture {
        roots: vec![],
        files: BTreeMap::from([(
            "D:/SteamLib/steamapps".into(),
            vec!["appmanifest_594650.acf".into()],
        )]),
        texts: BTreeMap::from([
            (
                "C:/Steam/steamapps/libraryfolders.vdf".into(),
                r#""libraryfolders" { "0" { "path" "D:\\SteamLib" } }"#.into(),
            ),
            (
                "D:/SteamLib/steamapps/appmanifest_594650.acf".into(),
                r#""AppState" { "appid" "594650" "name" "Hunt: Showdown" "installdir" "Hunt Showdown" "StateFlags" "4" }"#.into(),
            ),
        ]),
        reg_strings: BTreeMap::from([(
            "HKCU:software\\valve\\steam:SteamPath".into(),
            "C:/Steam".into(),
        )]),
        reg_subkeys: vec![],
        storage: BTreeMap::new(),
        candidates: vec![],
        errors: vec![],
    };
    package.run_discovery("steam", &mut steam_host).unwrap();
    assert_eq!(
        steam_host.candidates,
        vec![(
            "D:/SteamLib/steamapps/common/Hunt Showdown/bin/win_x64/HuntGame.exe".into(),
            "Hunt: Showdown".into(),
            "594650".into(),
            false,
        )]
    );

    // 2. Epic valid .item + malformed .item resilience
    let mut epic_host = ScannerFixture {
        roots: vec!["C:/ProgramData/Epic/Manifests".into()],
        files: BTreeMap::from([(
            "C:/ProgramData/Epic/Manifests".into(),
            vec!["broken.item".into(), "valid.item".into()],
        )]),
        texts: BTreeMap::from([
            (
                "C:/ProgramData/Epic/Manifests/broken.item".into(),
                "{not json".into(),
            ),
            ("C:/ProgramData/Epic/Manifests/valid.item".into(), epic_item),
        ]),
        reg_strings: BTreeMap::new(),
        reg_subkeys: vec![],
        storage: BTreeMap::new(),
        candidates: vec![],
        errors: vec![],
    };
    package.run_discovery("epic", &mut epic_host).unwrap();
    assert_eq!(epic_host.errors.len(), 1);
    assert_eq!(
        epic_host.candidates,
        vec![(
            "D:/EpicLibrary/Example/Binaries/Win64/ExampleGame.exe".into(),
            "Example Epic Game".into(),
            "fixture-epic".into(),
            true,
        )]
    );

    // 3. EA valid installerdata.xml + malformed XML resilience
    let mut ea_host = ScannerFixture {
        roots: vec!["C:/EA Games".into()],
        files: BTreeMap::from([("C:/EA Games".into(), vec!["Broken".into(), "Good".into()])]),
        texts: BTreeMap::from([
            (
                "C:/EA Games/Broken/__Installer/installerdata.xml".into(),
                "<unclosed>".into(),
            ),
            (
                "C:/EA Games/Good/__Installer/installerdata.xml".into(),
                ea_xml,
            ),
        ]),
        reg_strings: BTreeMap::new(),
        reg_subkeys: vec![],
        storage: BTreeMap::new(),
        candidates: vec![],
        errors: vec![],
    };
    package.run_discovery("ea", &mut ea_host).unwrap();
    assert_eq!(ea_host.errors.len(), 1);
    assert_eq!(
        ea_host.candidates,
        vec![(
            "C:/EA Games/Good/Bin/ExampleEA.exe".into(),
            "Example EA Game".into(),
            "123456".into(),
            true,
        )]
    );

    // 4. Ubisoft Connect enum_subkeys from fixture JSON
    let mut ubi_dedup = BTreeMap::<String, RegistrySubkey>::new();
    for item in &ubisoft_json {
        let id = item["id"].as_str().unwrap().to_string();
        let entry = ubi_dedup
            .entry(id.clone())
            .or_insert_with(|| RegistrySubkey {
                name: id,
                values: BTreeMap::new(),
            });
        for field in ["InstallDir", "Executable"] {
            if let Some(val) = item.get(field).and_then(|v| v.as_str()) {
                entry
                    .values
                    .entry(field.into())
                    .or_insert_with(|| val.into());
            }
        }
    }
    let mut ubi_host = ScannerFixture {
        roots: vec![],
        files: BTreeMap::from([("D:/Ubisoft/Example".into(), vec!["Example.exe".into()])]),
        texts: BTreeMap::new(),
        reg_strings: BTreeMap::new(),
        reg_subkeys: ubi_dedup.into_values().collect(),
        storage: BTreeMap::new(),
        candidates: vec![],
        errors: vec![],
    };
    package.run_discovery("ubisoft", &mut ubi_host).unwrap();
    assert_eq!(
        ubi_host
            .candidates
            .iter()
            .map(|(_, _, id, verified)| (id.as_str(), *verified))
            .collect::<Vec<_>>(),
        [("90001", false), ("90002", true)]
    );

    // 4.5. WeGame via HKCU\Software\Rail + WeGameApps\rail_apps + UE Binaries/Win64 + malformed JSON resilience
    let mut wegame_host = ScannerFixture {
        roots: vec!["D:/WeGameApps".into()],
        files: BTreeMap::from([
            (
                "D:/WeGameApps/rail_apps".into(),
                vec!["Broken(2000001)".into(), "Wukong(2002122)".into()],
            ),
            (
                "D:/WeGameApps/rail_apps/Wukong(2002122)".into(),
                vec!["b1".into(), "rail_files".into()],
            ),
            (
                "D:/WeGameApps/rail_apps/Wukong(2002122)/b1/Binaries/Win64".into(),
                vec!["b1-Win64-Shipping.exe".into(), "rail_helper.exe".into()],
            ),
            (
                "D:/WeGameApps/rail_apps/BosGame(2000806)".into(),
                vec!["BosClient.exe".into()],
            ),
        ]),
        texts: BTreeMap::from([
            (
                "D:/WeGameApps/rail_apps/Broken(2000001)/rail_files/rail_game_identify.json".into(),
                "{invalid".into(),
            ),
            (
                "D:/WeGameApps/rail_apps/Wukong(2002122)/rail_files/rail_game_identify.json".into(),
                wegame_identify,
            ),
        ]),
        reg_strings: BTreeMap::new(),
        reg_subkeys: vec![RegistrySubkey {
            name: "Bosclient".into(),
            values: BTreeMap::from([
                (
                    "InstallPath".into(),
                    r"D:\WeGameApps\rail_apps\BosGame(2000806)".into(),
                ),
                (
                    "setup_x64".into(),
                    r"D:\WeGameApps\rail_apps\BosGame(2000806)\BosClient.exe".into(),
                ),
            ]),
        }],
        storage: BTreeMap::new(),
        candidates: vec![],
        errors: vec![],
    };
    package.run_discovery("wegame", &mut wegame_host).unwrap();
    assert_eq!(wegame_host.errors.len(), 1);
    assert_eq!(
        wegame_host.candidates,
        vec![
            (
                "D:/WeGameApps/rail_apps/BosGame(2000806)/BosClient.exe".into(),
                "BosGame".into(),
                "2000806".into(),
                true,
            ),
            (
                "D:/WeGameApps/rail_apps/Wukong(2002122)/b1/Binaries/Win64/b1-Win64-Shipping.exe"
                    .into(),
                "Example WeGame Title".into(),
                "2002122".into(),
                false,
            ),
        ]
    );

    // The same game becomes verified only when the identify file names a launch target.
    wegame_host.texts.insert(
        "D:/WeGameApps/rail_apps/Wukong(2002122)/rail_files/rail_game_identify.json".into(),
        r#"{"game_id":"2002122","launch_exe":"b1/Binaries/Win64/b1-Win64-Shipping.exe"}"#.into(),
    );
    wegame_host.candidates.clear();
    package.run_discovery("wegame", &mut wegame_host).unwrap();
    assert!(
        wegame_host
            .candidates
            .iter()
            .any(|(path, _, id, verified)| {
                id == "2002122" && path.ends_with("/b1-Win64-Shipping.exe") && *verified
            })
    );

    // 5. Declarative UI + storage round-trip controlling discovery providers & custom_dirs
    let mut rt = crate::runtime::load(
        package.manifest.runtime,
        &package.manifest.id,
        package.source.as_deref().unwrap(),
        &package.manifest.permissions,
        &package.manifest.effective_ui_slots(),
        crate::storage::PluginStorage::default(),
        Some(package.files.clone()),
    )
    .unwrap();
    let snap = legion_common::Snapshot {
        mock: true,
        agent_version: None,
        performance_mode: None,
        performance_modes: vec![],
        battery_conservation: None,
        machine: None,
        conflicts: None,
        telemetry: Default::default(),
        advanced: Default::default(),
        active_plugins: vec![],
        extensions: None,
    };
    let views = rt.render_ui(&snap).unwrap();
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].slot, UiSlot::GameSchedulerDiscovery);
    assert_eq!(views[0].controls.len(), 7);

    // Disable Steam via UI action and add a custom directory
    rt.on_ui_action(
        "scanner-config",
        "source_steam",
        &legion_common::plugin_ui::UiActionValue::Bool(false),
        &snap,
    )
    .unwrap();
    rt.on_ui_action(
        "scanner-config",
        "custom_dirs",
        &legion_common::plugin_ui::UiActionValue::DirectoryAdd(r"D:\MyGames".into()),
        &snap,
    )
    .unwrap();
    let dirty = rt.take_dirty_storage().expect("storage updated");
    let entries = dirty.entries().clone();

    // Steam must now be skipped because storage disabled it
    steam_host.candidates.clear();
    steam_host.storage = entries.clone();
    package.run_discovery("steam", &mut steam_host).unwrap();
    assert!(steam_host.candidates.is_empty());

    // custom_dir must now be enabled and scan D:\MyGames
    let mut custom_host = ScannerFixture {
        roots: vec![],
        files: BTreeMap::from([("D:/MyGames".into(), vec!["MyGame.exe".into()])]),
        texts: BTreeMap::new(),
        reg_strings: BTreeMap::new(),
        reg_subkeys: vec![],
        storage: entries,
        candidates: vec![],
        errors: vec![],
    };
    package
        .run_discovery("custom_dir", &mut custom_host)
        .unwrap();
    assert_eq!(
        custom_host.candidates,
        vec![(
            "D:/MyGames/MyGame.exe".into(),
            "MyGame".into(),
            "".into(),
            false
        )]
    );
}
