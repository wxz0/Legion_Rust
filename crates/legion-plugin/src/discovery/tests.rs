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

fn package() -> Files {
    [
        (
            "manifest.toml",
            include_bytes!("../../../../plugins/game-library-scanner/manifest.toml").as_slice(),
        ),
        (
            "plugin.lua",
            include_bytes!("../../../../plugins/game-library-scanner/plugin.lua").as_slice(),
        ),
        (
            "lib/steam.lua",
            include_bytes!("../../../../plugins/game-library-scanner/lib/steam.lua").as_slice(),
        ),
        (
            "lib/custom_dir.lua",
            include_bytes!("../../../../plugins/game-library-scanner/lib/custom_dir.lua")
                .as_slice(),
        ),
    ]
    .into_iter()
    .map(|(path, bytes)| (path.into(), bytes.to_vec()))
    .collect()
}

#[test]
fn external_steam_library_requires_approval_and_maps_hunt() {
    let script = Script::from_files(package(), "plugin.lua").unwrap();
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
    let mut files = package();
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
