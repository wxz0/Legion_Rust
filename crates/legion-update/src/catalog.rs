use std::collections::BTreeSet;

use legion_trust::{MAX_ARCHIVE_SIZE, TrustError, Version, is_plugin_id, validate_github_url};
use serde::Deserialize;

use crate::{
    Error, PLUGIN_REPO, UpdateSource, check_asset, normalize_text, plugin_changelog_tag,
    stable_version,
};

pub const MAX_CATALOG_PLUGINS: usize = 256;

#[derive(Debug, Deserialize)]
pub struct Catalog {
    schema_version: u32,
    registry: String,
    generated_at: String,
    pub(crate) key_id: String,
    plugins: Vec<CatalogPlugin>,
    #[serde(skip, default)]
    pub(crate) source: UpdateSource,
}

#[derive(Debug, Deserialize)]
pub struct CatalogPlugin {
    pub id: String,
    pub name: String,
    pub trust_tier: String,
    pub publisher: String,
    pub author: String,
    pub summary: String,
    pub kind: String,
    repo_url: String,
    latest_version: String,
    releases: Vec<PluginRelease>,
}

#[derive(Debug, Deserialize)]
pub struct PluginRelease {
    pub version: String,
    min_host_version: u32,
    max_host_version: u32,
    min_app_version: String,
    pub platforms: Vec<String>,
    pub declared_permissions: Vec<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub ui_slots: Vec<String>,
    archive_asset: String,
    pub(crate) archive_url: String,
    pub(crate) archive_size: usize,
    pub(crate) archive_sha256: String,
    pub(crate) package_manifest_url: String,
    pub(crate) package_sig_url: String,
    changelog_url: String,
}

impl Catalog {
    pub fn plugins(&self) -> &[CatalogPlugin] {
        &self.plugins
    }

    pub fn compatible(
        &self,
        id: &str,
        host: u32,
        app_version: &str,
    ) -> Option<(&CatalogPlugin, &PluginRelease)> {
        let app = Version::parse(app_version).ok()?;
        let plugin = self.plugins.iter().find(|plugin| plugin.id == id)?;
        let (_, release) = plugin
            .releases
            .iter()
            .filter(|release| (release.min_host_version..=release.max_host_version).contains(&host))
            .filter(|release| Version::parse(&release.min_app_version).is_ok_and(|min| min <= app))
            .filter_map(|release| Some((Version::parse(&release.version).ok()?, release)))
            .max_by(|(a, _), (b, _)| a.cmp(b))?;
        Some((plugin, release))
    }

    pub(crate) fn validate(&mut self) -> Result<(), Error> {
        if self.schema_version != 1
            || self.registry != "LegionRustOfficialPlugins"
            || self.generated_at.trim().is_empty()
            || self.plugins.len() > MAX_CATALOG_PLUGINS
        {
            return Err(Error::Metadata("unexpected plugin catalog schema or size"));
        }
        let mut ids = BTreeSet::new();
        for plugin in &mut self.plugins {
            if !is_plugin_id(&plugin.id)
                || !ids.insert(&plugin.id)
                || !matches!(plugin.kind.as_str(), "plugin" | "event" | "game_discovery")
                || !matches!(plugin.trust_tier.as_str(), "official" | "community")
                || plugin.publisher.trim().is_empty()
                || plugin.name.trim().is_empty()
                || plugin.releases.is_empty()
                || plugin.releases.len() > 32
            {
                return Err(Error::Metadata("invalid plugin identity"));
            }
            validate_github_url(&plugin.repo_url, PLUGIN_REPO, "tree/")?;
            let mut versions = BTreeSet::new();
            for release in &mut plugin.releases {
                if !versions.insert(release.validate(&plugin.id)?) {
                    return Err(Error::Metadata("duplicate plugin version"));
                }
            }
            if versions.last() != Some(&stable_version(&plugin.latest_version)?) {
                return Err(Error::Metadata("latest version is inconsistent"));
            }
        }
        Ok(())
    }
}

impl PluginRelease {
    pub fn changelog_url(&self) -> &str {
        &self.changelog_url
    }

    pub(crate) fn prefix(&self, id: &str) -> String {
        format!("releases/download/{id}-v{}/", self.version)
    }

    fn validate(&mut self, id: &str) -> Result<Version, Error> {
        let version = stable_version(&self.version)?;
        stable_version(&self.min_app_version)?;
        if self.min_host_version == 0 || self.min_host_version > self.max_host_version {
            return Err(Error::Metadata("invalid plugin host version range"));
        }
        check_asset(&self.archive_sha256, self.archive_size, MAX_ARCHIVE_SIZE)?;
        normalize_text(
            &mut self.summary,
            500,
            true,
            "invalid plugin release summary",
        )?;
        if self.ui_slots.len() > 16 {
            return Err(Error::Metadata("too many plugin release UI slots"));
        }
        for slot in &mut self.ui_slots {
            normalize_text(slot, 64, false, "invalid plugin release UI slot")?;
            if slot.is_empty() {
                return Err(Error::Metadata("empty plugin release UI slot"));
            }
        }
        let repo = format!("https://github.com/{PLUGIN_REPO}");
        let assets = format!("{repo}/{}", self.prefix(id));
        if self.archive_asset != format!("{id}-{version}.zip")
            || self.archive_url != format!("{assets}{}", self.archive_asset)
            || self.package_manifest_url != format!("{assets}package.json")
            || self.package_sig_url != format!("{assets}package.sig")
            || plugin_changelog_tag(&self.changelog_url) != Some((id, self.version.as_str()))
        {
            return Err(TrustError::Url.into());
        }
        Ok(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn plugin(id: &str) -> Value {
        let base = format!("https://github.com/{PLUGIN_REPO}");
        let assets = format!("{base}/releases/download/{id}-v1.0.0");
        json!({
            "id": id,
            "name": "Example",
            "trust_tier": "official",
            "publisher": "Legion Rust",
            "author": "Legion Rust",
            "summary": "Example plugin",
            "kind": "plugin",
            "repo_url": format!("{base}/tree/main/{id}"),
            "latest_version": "1.0.0",
            "future_plugin_field": true,
            "releases": [{
                "version": "1.0.0",
                "min_host_version": 1,
                "max_host_version": 2,
                "min_app_version": "0.1.0",
                "platforms": ["windows"],
                "declared_permissions": [],
                "archive_asset": format!("{id}-1.0.0.zip"),
                "archive_url": format!("{assets}/{id}-1.0.0.zip"),
                "archive_size": 42,
                "archive_sha256": "0".repeat(64),
                "package_manifest_url": format!("{assets}/package.json"),
                "package_sig_url": format!("{assets}/package.sig"),
                "changelog_url": format!("{base}/releases/tag/{id}-v1.0.0"),
                "future_release_field": true
            }]
        })
    }

    fn catalog(plugins: Vec<Value>) -> Value {
        json!({
            "schema_version": 1,
            "registry": "LegionRustOfficialPlugins",
            "generated_at": "2026-12-25",
            "key_id": "plugin-key-1",
            "plugins": plugins,
            "future_catalog_field": true
        })
    }

    fn validated(plugins: Vec<Value>) -> Result<Catalog, Error> {
        let mut catalog: Catalog = serde_json::from_value(catalog(plugins))?;
        catalog.validate()?;
        Ok(catalog)
    }

    #[test]
    fn ignores_future_fields_and_defaults_missing_release_preview() {
        let catalog = validated(vec![plugin("example")]).unwrap();
        let (_, release) = catalog.compatible("example", 1, "0.1.0").unwrap();
        assert!(release.summary.is_empty());
        assert!(release.ui_slots.is_empty());
        assert!(release.changelog_url().ends_with("/tag/example-v1.0.0"));
    }

    #[test]
    fn normalizes_release_preview_and_accepts_the_matching_gitee_changelog() {
        let mut plugin = plugin("example");
        let release = &mut plugin["releases"][0];
        release["summary"] = json!(" 新增功能\n修复问题 ");
        release["ui_slots"] = json!([" example-slot "]);
        let url = "https://gitee.com/cxzwn/legion-rust-plugins/releases/tag/example-v1.0.0";
        release["changelog_url"] = json!(url);
        let catalog = validated(vec![plugin]).unwrap();
        let (_, release) = catalog.compatible("example", 1, "0.1.0").unwrap();
        assert_eq!(release.summary, "新增功能\n修复问题");
        assert_eq!(release.ui_slots, ["example-slot"]);
        assert_eq!(release.changelog_url(), url);
    }

    #[test]
    fn rejects_invalid_release_preview_and_mismatched_changelog() {
        for (field, value) in [
            ("summary", json!("x".repeat(501))),
            ("summary", json!("fix\r\n")),
            ("ui_slots", json!(vec!["slot"; 17])),
            ("ui_slots", json!(["x".repeat(65)])),
            ("ui_slots", json!([" "])),
            ("ui_slots", json!(["slot\t"])),
            (
                "changelog_url",
                json!("https://github.com/wxz0/legion-rust-plugins/releases/tag/other-v1.0.0"),
            ),
        ] {
            let mut plugin = plugin("example");
            plugin["releases"][0][field] = value;
            assert!(validated(vec![plugin]).is_err(), "{field}");
        }
    }

    #[test]
    fn enforces_expanded_plugin_count_limit() {
        let plugins = (0..MAX_CATALOG_PLUGINS)
            .map(|index| plugin(&format!("example-{index}")))
            .collect();
        assert_eq!(
            validated(plugins).unwrap().plugins().len(),
            MAX_CATALOG_PLUGINS
        );
        let plugins = (0..=MAX_CATALOG_PLUGINS)
            .map(|index| plugin(&format!("example-{index}")))
            .collect();
        assert!(validated(plugins).is_err());
    }
}
