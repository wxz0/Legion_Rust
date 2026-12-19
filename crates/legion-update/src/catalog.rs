use std::collections::BTreeSet;

use legion_trust::{MAX_ARCHIVE_SIZE, TrustError, Version, is_plugin_id, validate_github_url};
use serde::Deserialize;

use crate::{Error, PLUGIN_REPO, UpdateSource, check_asset, stable_version};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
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
#[serde(deny_unknown_fields)]
pub struct PluginRelease {
    pub version: String,
    min_host_version: u32,
    max_host_version: u32,
    min_app_version: String,
    pub platforms: Vec<String>,
    pub declared_permissions: Vec<String>,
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

    pub(crate) fn validate(&self) -> Result<(), Error> {
        if self.schema_version != 1
            || self.registry != "LegionRustOfficialPlugins"
            || self.generated_at.trim().is_empty()
            || self.plugins.len() > 64
        {
            return Err(Error::Metadata("unexpected plugin catalog schema or size"));
        }
        let mut ids = BTreeSet::new();
        for plugin in &self.plugins {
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
            for release in &plugin.releases {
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
    pub(crate) fn prefix(&self, id: &str) -> String {
        format!("releases/download/{id}-v{}/", self.version)
    }

    fn validate(&self, id: &str) -> Result<Version, Error> {
        let version = stable_version(&self.version)?;
        stable_version(&self.min_app_version)?;
        if self.min_host_version == 0 || self.min_host_version > self.max_host_version {
            return Err(Error::Metadata("invalid plugin host version range"));
        }
        check_asset(&self.archive_sha256, self.archive_size, MAX_ARCHIVE_SIZE)?;
        let repo = format!("https://github.com/{PLUGIN_REPO}");
        let assets = format!("{repo}/{}", self.prefix(id));
        if self.archive_asset != format!("{id}-{version}.zip")
            || self.archive_url != format!("{assets}{}", self.archive_asset)
            || self.package_manifest_url != format!("{assets}package.json")
            || self.package_sig_url != format!("{assets}package.sig")
            || self.changelog_url != format!("{repo}/releases/tag/{id}-v{version}")
        {
            return Err(TrustError::Url.into());
        }
        Ok(version)
    }
}
