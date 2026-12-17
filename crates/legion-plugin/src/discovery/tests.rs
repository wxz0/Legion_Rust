use super::*;

#[derive(Default)]
struct Fixture {
    allow_external: bool,
    requested: Vec<String>,
    candidates: Vec<(String, String)>,
}

impl Host for Fixture {
    fn roots(&mut self) -> io::Result<Vec<String>> {
        Ok(vec!["C:/Steam".into()])
    }

    fn approve_root(&mut self, path: &str) -> io::Result<bool> {
        self.requested.push(path.into());
        Ok(self.allow_external)
    }

    fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
        Ok(match path {
            "C:/Steam/steamapps/libraryfolders.vdf" => Some(
                r#""libraryfolders" { "1" { "path" "D:/SteamLibrary" } }"#.into(),
            ),
            "D:/SteamLibrary/steamapps/appmanifest_594650.acf" if self.allow_external => Some(
                r#""AppState" { "appid" "594650" "name" "Hunt: Showdown" "installdir" "Hunt" "StateFlags" "4" }"#.into(),
            ),
            "D:/SteamLibrary/steamapps/appmanifest_1234.acf" if self.allow_external => Some(
                r#""AppState" { "appid" "1234" "installdir" "../unapproved" "StateFlags" "4" }"#.into(),
            ),
            _ => None,
        })
    }

    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>> {
        Ok(
            if directory == "D:/SteamLibrary/steamapps" && self.allow_external {
                vec![
                    "appmanifest_594650.acf".into(),
                    "appmanifest_1234.acf".into(),
                ]
            } else {
                Vec::new()
            },
        )
    }

    fn candidate(
        &mut self,
        path: &str,
        _title: &str,
        platform_id: Option<&str>,
    ) -> io::Result<bool> {
        self.candidates
            .push((path.into(), platform_id.unwrap_or_default().into()));
        Ok(true)
    }
}

fn scanner_package() -> Files {
    use std::fs;
    let directory = fixture_dir();
    let mut files = Files::new();
    for path in ["manifest.toml", "plugin.lua"] {
        files.insert(path.into(), fs::read(directory.join(path)).unwrap());
    }
    for entry in fs::read_dir(directory.join("lib")).unwrap() {
        let file = entry.unwrap();
        let path = format!("lib/{}", file.file_name().to_str().unwrap());
        files.insert(path, fs::read(file.path()).unwrap());
    }
    files
}

fn fixture_dir() -> std::path::PathBuf {
    std::env::var_os("LEGION_SCANNER_FIXTURE_DIR")
        .map(std::path::PathBuf::from)
        .expect("set LEGION_SCANNER_FIXTURE_DIR to the official scanner directory in legion-rust-plugins")
}

fn runtime_package() -> Files {
    Files::from([
        (
            "manifest.toml".into(),
            br#"id = "test-scanner"
version = "1.0.0"
host_version = 2
kind = "game_discovery"
trust_tier = "official"
permissions = ["game_discovery_read"]
sources = ["steam"]
"#
            .to_vec(),
        ),
        ("plugin.lua".into(), b"return function() end".to_vec()),
    ])
}

#[test]
#[ignore = "requires scanner sources from the independent plugin repository"]
fn external_steam_library_requires_approval_and_maps_hunt() {
    let script = Script::from_files(scanner_package(), "plugin.lua").unwrap();
    let mut fixture = Fixture::default();
    script.run(Source::Steam, &mut fixture).unwrap();
    assert_eq!(fixture.requested, ["D:/SteamLibrary"]);
    assert!(fixture.candidates.is_empty());
    fixture.allow_external = true;
    script.run(Source::Steam, &mut fixture).unwrap();
    assert_eq!(
        fixture.candidates,
        [(
            "D:/SteamLibrary/steamapps/common/Hunt/bin/win_x64/HuntGame.exe".into(),
            "594650".into()
        )]
    );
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
    let error = script
        .run(Source::Steam, &mut Fixture::default())
        .unwrap_err();
    assert!(error.to_string().contains("instruction budget"));
}

struct Platforms {
    source: Source,
    approved: bool,
    paths: Vec<String>,
    requests: Vec<String>,
    errors: Vec<String>,
}

impl Platforms {
    fn new(source: Source) -> Self {
        Self {
            source,
            approved: false,
            paths: Vec::new(),
            requests: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn sample(name: &str) -> String {
        std::fs::read_to_string(fixture_dir().join("tests").join(name)).unwrap()
    }
}

impl Host for Platforms {
    fn roots(&mut self) -> io::Result<Vec<String>> {
        let root = match self.source {
            Source::Epic => "C:/Epic/Manifests",
            Source::Ea => "E:/EA Games",
            _ => return Ok(Vec::new()),
        };
        Ok(vec![root.into()])
    }

    fn approve_root(&mut self, path: &str) -> io::Result<bool> {
        self.requests.push(path.replace('\\', "/"));
        Ok(self.approved)
    }

    fn read_text(&mut self, path: &str) -> io::Result<Option<String>> {
        Ok(match path {
            "C:/Epic/Manifests/good.item" => Some(Self::sample("epic.item")),
            "C:/Epic/Manifests/broken.item" => Some("{broken".into()),
            "C:/Epic/Manifests/outside.item" => Some(
                Self::sample("epic.item")
                    .replace("Binaries/Win64/ExampleGame.exe", "../../Outside.exe"),
            ),
            "E:/EA Games/Example/__Installer/installerdata.xml" => {
                Some(Self::sample("installerdata.xml"))
            }
            "E:/EA Games/Damaged/__Installer/installerdata.xml" => Some("<game><title>".into()),
            _ => None,
        })
    }

    fn list_files(&mut self, directory: &str) -> io::Result<Vec<String>> {
        let files: &[&str] = match directory {
            "C:/Epic/Manifests" => &["broken.item", "good.item", "outside.item"],
            "E:/EA Games" => &["Damaged", "Example", "../Other"],
            "D:/Ubisoft/Example" => &["Example11.exe", "Example12.exe", "uninstall.exe"],
            _ => &[],
        };
        Ok(files.iter().map(|file| (*file).into()).collect())
    }

    fn registered_installs(&mut self) -> io::Result<Vec<RegisteredInstall>> {
        let values: Vec<serde_json::Value> =
            serde_json::from_str(&Self::sample("ubisoft-installs.json")).unwrap();
        let mut installs = BTreeMap::new();
        for value in values {
            let id = value["id"].as_str().unwrap().to_owned();
            installs
                .entry(id.clone())
                .or_insert_with(|| RegisteredInstall {
                    id,
                    directory: value["InstallDir"].as_str().unwrap().into(),
                    executable: value["Executable"].as_str().map(str::to_owned),
                });
        }
        Ok(installs.into_values().collect())
    }

    fn metadata_error(&mut self, _path: &str, message: &str) {
        self.errors.push(message.into());
    }

    fn candidate(
        &mut self,
        path: &str,
        _title: &str,
        _platform_id: Option<&str>,
    ) -> io::Result<bool> {
        self.paths.push(path.replace('\\', "/"));
        Ok(true)
    }
}

#[test]
#[ignore = "requires scanner sources from the independent plugin repository"]
fn launcher_manifests_and_ubisoft_paths_preserve_source_grants() {
    let scanner = Script::from_files(scanner_package(), "plugin.lua").unwrap();
    let mut epic = Platforms::new(Source::Epic);
    scanner.run(Source::Epic, &mut epic).unwrap();
    assert_eq!(epic.requests, ["D:/EpicLibrary/Example"]);
    assert!(epic.paths.is_empty());
    epic.approved = true;
    scanner.run(Source::Epic, &mut epic).unwrap();
    assert_eq!(
        epic.paths,
        ["D:/EpicLibrary/Example/Binaries/Win64/ExampleGame.exe"]
    );
    assert_eq!(epic.errors.len(), 2);
    assert!(
        epic.errors
            .iter()
            .all(|message| message.contains("invalid Epic"))
    );

    let mut ea = Platforms::new(Source::Ea);
    scanner.run(Source::Ea, &mut ea).unwrap();
    assert_eq!(ea.paths, ["E:/EA Games/Example/Bin/ExampleEA.exe"]);
    assert_eq!(ea.errors, ["invalid EA installerdata.xml"]);

    let mut ubi = Platforms::new(Source::Ubisoft);
    scanner.run(Source::Ubisoft, &mut ubi).unwrap();
    assert_eq!(ubi.requests, ["D:/Ubisoft/Example", "E:/Ubisoft/Other"]);
    assert!(ubi.paths.is_empty());
    ubi.approved = true;
    scanner.run(Source::Ubisoft, &mut ubi).unwrap();
    assert_eq!(
        ubi.paths,
        [
            "D:/Ubisoft/Example/Example11.exe",
            "D:/Ubisoft/Example/Example12.exe",
            "E:/Ubisoft/Other/bin/OtherGame.exe",
        ]
    );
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
version = "1.0.0"
host_version = 2
kind = "game_discovery"
runtime = "wasm"
trust_tier = "official"
permissions = ["game_discovery_read"]
sources = ["steam"]
ui_slots = ["game_scheduler.discovery"]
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
