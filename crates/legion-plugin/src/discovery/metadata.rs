use legion_common::plugin_discovery::Source;
use roxmltree::{Document, ParsingOptions};
use serde::Deserialize;

pub(super) struct Install {
    pub id: String,
    pub title: String,
    pub directory: String,
    pub executables: Vec<String>,
}

pub(super) fn parse(source: Source, input: &str) -> Result<Option<Install>, &'static str> {
    if input.len() > 256 * 1024 {
        return Err("game manifest exceeds 256 KiB");
    }
    let input = input.trim_start_matches('\u{feff}');
    match source {
        Source::Epic => epic(input),
        Source::Ea => ea(input),
        _ => Ok(None),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Epic {
    app_name: Option<String>,
    display_name: Option<String>,
    install_location: Option<String>,
    launch_executable: Option<String>,
    #[serde(rename = "bIsIncompleteInstall", default)]
    incomplete: bool,
    #[serde(rename = "bIsApplication")]
    application: Option<bool>,
}

fn epic(input: &str) -> Result<Option<Install>, &'static str> {
    let item: Epic = serde_json::from_str(input).map_err(|_| "invalid Epic .item manifest")?;
    if item.incomplete || item.application == Some(false) {
        return Ok(None);
    }
    let Some((directory, executable)) = item.install_location.zip(item.launch_executable) else {
        return Ok(None);
    };
    Ok(Some(Install {
        id: item.app_name.unwrap_or_default(),
        title: item.display_name.unwrap_or_default(),
        directory,
        executables: vec![executable],
    }))
}

fn ea(input: &str) -> Result<Option<Install>, &'static str> {
    let document = Document::parse_with_options(
        input,
        ParsingOptions {
            nodes_limit: 4096,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| "invalid EA installerdata.xml")?;
    let root = document.root_element();
    let mut install = Install {
        id: String::new(),
        title: String::new(),
        directory: String::new(),
        executables: Vec::new(),
    };
    for node in root.descendants().filter(|node| node.is_element()) {
        let name = node.tag_name().name();
        let value = node.text().unwrap_or_default().trim();
        if value.is_empty() {
            continue;
        }
        if name.eq_ignore_ascii_case("contentID") && install.id.is_empty() {
            install.id = value.into();
        } else if name.eq_ignore_ascii_case("title") && install.title.is_empty() {
            install.title = value.into();
        } else if name.eq_ignore_ascii_case("filePath")
            && node
                .parent_element()
                .is_some_and(|parent| parent.tag_name().name().eq_ignore_ascii_case("executable"))
            && value.to_ascii_lowercase().ends_with(".exe")
            && install.executables.len() < 16
        {
            install.executables.push(value.into());
        }
    }
    Ok(
        (!install.id.is_empty() || !install.title.is_empty() || !install.executables.is_empty())
            .then_some(install),
    )
}
