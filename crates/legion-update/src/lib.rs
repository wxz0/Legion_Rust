mod catalog;
#[cfg(windows)]
mod storage;

use std::time::Duration;

pub use catalog::{Catalog, CatalogPlugin, PluginRelease};
use legion_trust::{
    MAX_FILE_SIZE, SigningDomain, TrustError, VerifiedPackage, Version, decode_sha256,
    read_archive, require_newer, validate_github_url, verify_sha256,
};
use reqwest::{Client, StatusCode, Url, header::LOCATION, redirect::Policy};
use serde::Deserialize;
#[cfg(windows)]
pub use storage::{PreparedInstaller, install_plugin, stage_installer};

pub const RELEASE_REPO: &str = "wxz0/Legion_Rust";
pub const PLUGIN_REPO: &str = "wxz0/legion-rust-plugins";
const INSTALLER_NAME: &str = "Legion-Setup.exe";
const MAX_INSTALLER: usize = 128 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Trust(#[from] TrustError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid signed metadata: {0}")]
    Metadata(&'static str),
    #[error("could not parse the signed manifest")]
    Json(#[from] serde_json::Error),
    #[error("connection to GitHub failed")]
    Network(#[source] reqwest::Error),
    #[error("GitHub returned HTTP {0}")]
    Http(StatusCode),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    name: String,
    url: String,
    size: usize,
    sha256: String,
}

#[derive(Clone, Debug)]
pub struct Update(UpdateManifest);

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateManifest {
    schema_version: u32,
    product: String,
    key_id: String,
    version: String,
    notes_url: String,
    installer: Asset,
}

impl Update {
    pub fn version(&self) -> &str {
        &self.0.version
    }
}

impl UpdateManifest {
    fn validate(&self, current_version: &str) -> Result<bool, Error> {
        if self.schema_version != 1 || self.product != "LegionRust" {
            return Err(Error::Metadata("unexpected update product or schema"));
        }
        let version = stable_version(&self.version)?;
        let base = format!("https://github.com/{RELEASE_REPO}/releases");
        if self.notes_url != format!("{base}/tag/v{version}")
            || self.installer.name != INSTALLER_NAME
            || self.installer.url != format!("{base}/download/v{version}/{INSTALLER_NAME}")
        {
            return Err(TrustError::Url.into());
        }
        check_asset(&self.installer.sha256, self.installer.size, MAX_INSTALLER)?;
        if version == stable_version(current_version)? {
            return Ok(false);
        }
        require_newer(&self.version, current_version)?;
        Ok(true)
    }
}

pub struct Downloads(Client);

impl Downloads {
    pub fn new() -> Result<Self, Error> {
        Client::builder()
            .https_only(true)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(120))
            .redirect(Policy::none())
            .user_agent(concat!("LegionRust/", env!("CARGO_PKG_VERSION")))
            .build()
            .map(Self)
            .map_err(Error::Network)
    }

    pub async fn check_update(&self, current: &str) -> Result<Option<Update>, Error> {
        let prefix = "releases/latest/download/";
        let (manifest, signature) = self
            .pair(RELEASE_REPO, prefix, "update.json", "update.sig")
            .await?;
        let update: UpdateManifest = serde_json::from_slice(&manifest)?;
        SigningDomain::Release.verify(&update.key_id, &manifest, &signature)?;
        Ok(update.validate(current)?.then_some(Update(update)))
    }

    pub async fn download_installer(
        &self,
        update: &Update,
        current: &str,
    ) -> Result<Vec<u8>, Error> {
        require_newer(update.version(), current)?;
        let asset = &update.0.installer;
        let installer = self
            .fetch(RELEASE_REPO, "releases/download/", &asset.url, asset.size)
            .await?;
        verify_sha256(installer.as_slice(), asset.size as u64, &asset.sha256)?;
        Ok(installer)
    }

    pub async fn plugin_catalog(&self) -> Result<Catalog, Error> {
        let (manifest, signature) = self
            .pair(
                PLUGIN_REPO,
                "releases/download/catalog/",
                "catalog.json",
                "catalog.sig",
            )
            .await?;
        let catalog: Catalog = serde_json::from_slice(&manifest)?;
        SigningDomain::Plugin.verify(&catalog.key_id, &manifest, &signature)?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub async fn download_plugin(
        &self,
        catalog: &Catalog,
        id: &str,
        host: u32,
        app_version: &str,
    ) -> Result<VerifiedPackage, Error> {
        let (plugin, release) = catalog
            .compatible(id, host, app_version)
            .ok_or(Error::Metadata("no compatible plugin version"))?;
        let prefix = release.prefix(id);
        let archive = self
            .fetch(
                PLUGIN_REPO,
                &prefix,
                &release.archive_url,
                release.archive_size,
            )
            .await?;
        let manifest = self
            .fetch(
                PLUGIN_REPO,
                &prefix,
                &release.package_manifest_url,
                MAX_FILE_SIZE,
            )
            .await?;
        let signature = self
            .fetch(PLUGIN_REPO, &prefix, &release.package_sig_url, 64)
            .await?;
        verify_sha256(
            archive.as_slice(),
            release.archive_size as u64,
            &release.archive_sha256,
        )?;
        let package = read_archive(&archive, &manifest, &signature)?;
        let info = package.manifest();
        if info.id != id
            || info.version != release.version
            || info.host_version != host
            || info.kind != plugin.kind
            || info.trust_tier != plugin.trust_tier
            || info.publisher != plugin.publisher
            || info.declared_permissions != release.declared_permissions
        {
            return Err(Error::Metadata(
                "catalog and signed plugin package disagree",
            ));
        }
        Ok(package)
    }

    async fn pair(
        &self,
        repo: &str,
        prefix: &str,
        payload: &str,
        signature: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let base = format!("https://github.com/{repo}/{prefix}");
        let manifest = self
            .fetch(repo, prefix, &format!("{base}{payload}"), MAX_FILE_SIZE)
            .await?;
        let signature = self
            .fetch(repo, prefix, &format!("{base}{signature}"), 64)
            .await?;
        Ok((manifest, signature))
    }

    async fn fetch(
        &self,
        repo: &str,
        prefix: &str,
        asset: &str,
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        validate_github_url(asset, repo, prefix)?;
        let mut url = Url::parse(asset).map_err(|_| TrustError::Url)?;
        let asset_name = url
            .path()
            .rsplit('/')
            .next()
            .ok_or(TrustError::Url)?
            .to_owned();
        for _ in 0..5 {
            let mut response = self
                .0
                .get(url.clone())
                .send()
                .await
                .map_err(Error::Network)?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|value| value.to_str().ok());
                url = url
                    .join(location.ok_or(TrustError::Url)?)
                    .map_err(|_| TrustError::Url)?;
                check_redirect(&url, repo, &asset_name)?;
                continue;
            }
            if response.status() != StatusCode::OK {
                return Err(Error::Http(response.status()));
            }
            if response
                .content_length()
                .is_some_and(|len| len > max as u64)
            {
                return Err(TrustError::Limit("download size").into());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(Error::Network)? {
                if chunk.len() > max - body.len() {
                    return Err(TrustError::Limit("download size").into());
                }
                body.extend_from_slice(&chunk);
            }
            return Ok(body);
        }
        Err(TrustError::Url.into())
    }
}

fn stable_version(value: &str) -> Result<Version, Error> {
    let version = Version::parse(value).map_err(TrustError::from)?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(Error::Metadata("expected a stable X.Y.Z version"));
    }
    Ok(version)
}

fn check_asset(hash: &str, size: usize, max: usize) -> Result<(), Error> {
    decode_sha256(hash)?;
    if size == 0 || size > max {
        return Err(TrustError::Limit("asset size").into());
    }
    Ok(())
}

fn check_redirect(url: &Url, repo: &str, asset_name: &str) -> Result<(), Error> {
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return Err(TrustError::Url.into());
    }
    match url.host_str() {
        Some("github.com") if url.path().rsplit('/').next() == Some(asset_name) => {
            validate_github_url(url.as_str(), repo, "releases/download/")?;
        }
        Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
            if url.path().starts_with("/github-production-release-asset/")
                || url.path().starts_with("/github-production-release-asset-") => {}
        _ => return Err(TrustError::Url.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_github_release_asset_redirects() {
        for target in [
            "https://release-assets.githubusercontent.com/github-production-release-asset/123/asset-id?token=example",
            "https://release-assets.githubusercontent.com/github-production-release-asset-2e65be/123/asset-id?token=example",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/123/asset-id?token=example",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(&url, PLUGIN_REPO, "catalog.json").is_ok(),
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_redirects_outside_github_release_assets() {
        for target in [
            "https://release-assets.githubusercontent.com/github-production-release-assets/123/asset-id",
            "https://release-assets.githubusercontent.com/other/123/asset-id",
            "https://release-assets.githubusercontent.com.example.org/github-production-release-asset/123/asset-id",
            "http://release-assets.githubusercontent.com/github-production-release-asset/123/asset-id",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(&url, PLUGIN_REPO, "catalog.json").is_err(),
                "{url}"
            );
        }
    }
}
