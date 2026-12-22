//! Signed release manifest parsing, multi-source update checks, and official plugin catalog storage.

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
pub const GITEE_RELEASE_REPO: &str = "cxzwn/Legion_Rust";
pub const GITEE_PLUGIN_REPO: &str = "cxzwn/legion-rust-plugins";
pub const R2_DOWNLOAD_BASE: &str = "https://lrdownload.ccxzwnn.cv";
const INSTALLER_NAME: &str = "Legion-Setup.exe";
const MAX_INSTALLER: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateSource {
    #[default]
    GitHub,
    Gitee,
    CloudflareR2,
}

impl UpdateSource {
    fn host(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::Gitee => "gitee.com",
            Self::CloudflareR2 => "lrdownload.ccxzwnn.cv",
        }
    }

    fn repository(self, repo: &str) -> &str {
        match (self, repo) {
            (Self::Gitee, RELEASE_REPO) => GITEE_RELEASE_REPO,
            (Self::Gitee, PLUGIN_REPO) => GITEE_PLUGIN_REPO,
            _ => repo,
        }
    }

    fn asset_base(self, repo: &str, prefix: &str) -> String {
        match self {
            Self::CloudflareR2 => {
                let namespace = if repo == PLUGIN_REPO { "plugins/" } else { "" };
                format!("{R2_DOWNLOAD_BASE}/{namespace}{prefix}")
            }
            _ => format!("https://{}/{}/{prefix}", self.host(), self.repository(repo)),
        }
    }
}

fn source_order() -> [UpdateSource; 3] {
    match std::env::var("LEGION_UPDATE_SOURCE")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "github" => [
            UpdateSource::GitHub,
            UpdateSource::CloudflareR2,
            UpdateSource::Gitee,
        ],
        "gitee" => [
            UpdateSource::Gitee,
            UpdateSource::CloudflareR2,
            UpdateSource::GitHub,
        ],
        "r2" | "cloudflare" | "cloudflare-r2" => [
            UpdateSource::CloudflareR2,
            UpdateSource::Gitee,
            UpdateSource::GitHub,
        ],
        _ if mainland_china_locale() => [
            UpdateSource::Gitee,
            UpdateSource::CloudflareR2,
            UpdateSource::GitHub,
        ],
        _ => [
            UpdateSource::GitHub,
            UpdateSource::CloudflareR2,
            UpdateSource::Gitee,
        ],
    }
}

#[cfg(windows)]
fn mainland_china_locale() -> bool {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

    let mut locale = [0u16; 85];
    let length = unsafe { GetUserDefaultLocaleName(locale.as_mut_ptr(), locale.len() as i32) };
    if length <= 1 {
        return false;
    }
    String::from_utf16_lossy(&locale[..length as usize - 1])
        .to_ascii_lowercase()
        .ends_with("-cn")
}

#[cfg(not(windows))]
fn mainland_china_locale() -> bool {
    false
}

pub fn valid_notes_url(url: &str) -> bool {
    [UpdateSource::GitHub, UpdateSource::Gitee]
        .into_iter()
        .any(|source| {
            let prefix = source.asset_base(RELEASE_REPO, "releases/tag/v");
            url.strip_prefix(&prefix)
                .is_some_and(|version| stable_version(version).is_ok())
        })
}

fn mirror_url(source: UpdateSource, repo: &str, canonical: &str) -> Result<String, Error> {
    let mut url = Url::parse(canonical).map_err(|_| TrustError::Url)?;
    if url.scheme() != "https" || url.host_str() != Some("github.com") {
        return Err(TrustError::Url.into());
    }
    if source == UpdateSource::Gitee {
        url.set_host(Some(source.host()))
            .map_err(|_| TrustError::Url)?;
        let path = url.path();
        let github_prefix = format!("/{repo}/");
        if !path.starts_with(&github_prefix) {
            return Err(TrustError::Url.into());
        }
        url.set_path(&format!(
            "/{}/{}",
            source.repository(repo),
            &path[github_prefix.len()..]
        ));
    }
    if source == UpdateSource::CloudflareR2 {
        let github_prefix = format!("/{repo}/releases/");
        let path = url.path();
        if !path.starts_with(&github_prefix) {
            return Err(TrustError::Url.into());
        }
        return Ok(format!(
            "{R2_DOWNLOAD_BASE}/{}releases/{}",
            if repo == PLUGIN_REPO { "plugins/" } else { "" },
            &path[github_prefix.len()..]
        ));
    }
    Ok(url.to_string())
}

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
    #[error("connection to the update source failed")]
    Network(#[source] reqwest::Error),
    #[error("update source returned HTTP {0}")]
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
pub struct Update {
    manifest: UpdateManifest,
    source: UpdateSource,
}

#[derive(Clone, Debug, Deserialize)]
struct UpdateManifest {
    schema_version: u32,
    product: String,
    key_id: String,
    version: String,
    notes_url: String,
    installer: Asset,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    highlights: Vec<String>,
}

impl Update {
    pub fn version(&self) -> &str {
        &self.manifest.version
    }

    pub fn published_at(&self) -> &str {
        &self.manifest.published_at
    }

    pub fn summary(&self) -> &str {
        &self.manifest.summary
    }

    pub fn highlights(&self) -> &[String] {
        &self.manifest.highlights
    }

    pub fn notes_url(&self) -> &str {
        &self.manifest.notes_url
    }

    pub fn installer_size(&self) -> usize {
        self.manifest.installer.size
    }
}

impl UpdateManifest {
    fn validate(&mut self, current_version: &str) -> Result<bool, Error> {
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
        normalize_text(
            &mut self.published_at,
            32,
            false,
            "invalid publication date",
        )?;
        normalize_text(&mut self.summary, 240, true, "invalid release summary")?;
        if self.highlights.len() > 24 {
            return Err(Error::Metadata("too many release highlights"));
        }
        for highlight in &mut self.highlights {
            normalize_text(highlight, 200, false, "invalid release highlight")?;
        }
        self.highlights.retain(|highlight| !highlight.is_empty());
        if version == stable_version(current_version)? {
            return Ok(false);
        }
        require_newer(&self.version, current_version)?;
        Ok(true)
    }
}

fn normalize_text(
    value: &mut String,
    limit: usize,
    multiline: bool,
    error: &'static str,
) -> Result<(), Error> {
    let trimmed = value.trim();
    if trimmed.chars().count() > limit
        || value
            .chars()
            .any(|ch| ch.is_control() && !(multiline && ch == '\n'))
    {
        return Err(Error::Metadata(error));
    }
    *value = trimmed.to_owned();
    Ok(())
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
        let mut last_error = None;
        for source in source_order() {
            match self.check_update_from(source, current).await {
                Ok(update) => return Ok(update),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.expect("the update source list is non-empty"))
    }

    async fn check_update_from(
        &self,
        source: UpdateSource,
        current: &str,
    ) -> Result<Option<Update>, Error> {
        let prefix = match source {
            UpdateSource::GitHub => "releases/latest/download/".to_owned(),
            UpdateSource::Gitee => {
                let url =
                    format!("https://gitee.com/api/v5/repos/{GITEE_RELEASE_REPO}/releases/latest");
                let response = self.0.get(url).send().await.map_err(Error::Network)?;
                gitee_release_prefix(&read_response(response, MAX_FILE_SIZE, |_| {}).await?)?
            }
            UpdateSource::CloudflareR2 => "releases/latest/download/".to_owned(),
        };
        let (manifest_bytes, signature) = self
            .pair(source, RELEASE_REPO, &prefix, "update.json", "update.sig")
            .await?;
        let mut manifest: UpdateManifest = serde_json::from_slice(&manifest_bytes)?;
        SigningDomain::Release.verify(&manifest.key_id, &manifest_bytes, &signature)?;
        if !manifest.validate(current)? {
            return Ok(None);
        }
        if source != UpdateSource::CloudflareR2 {
            manifest.notes_url = mirror_url(source, RELEASE_REPO, &manifest.notes_url)?;
        }
        Ok(Some(Update { manifest, source }))
    }

    pub async fn download_installer(
        &self,
        update: &Update,
        current: &str,
    ) -> Result<Vec<u8>, Error> {
        self.download_installer_with_progress(update, current, |_, _| {})
            .await
    }

    pub async fn download_installer_with_progress<F>(
        &self,
        update: &Update,
        current: &str,
        mut on_progress: F,
    ) -> Result<Vec<u8>, Error>
    where
        F: FnMut(usize, usize),
    {
        require_newer(update.version(), current)?;
        let asset = &update.manifest.installer;
        let mut last_error = None;
        for source in source_order() {
            if source == update.source {
                match self.installer_from(source, asset, &mut on_progress).await {
                    Ok(bytes) => return Ok(bytes),
                    Err(error) => last_error = Some(error),
                }
            }
        }
        for source in source_order() {
            if source != update.source {
                on_progress(0, asset.size);
                match self.installer_from(source, asset, &mut on_progress).await {
                    Ok(bytes) => return Ok(bytes),
                    Err(error) => last_error = Some(error),
                }
            }
        }
        Err(last_error.expect("the update source list is non-empty"))
    }

    async fn installer_from(
        &self,
        source: UpdateSource,
        asset: &Asset,
        mut on_progress: impl FnMut(usize, usize),
    ) -> Result<Vec<u8>, Error> {
        let url = mirror_url(source, RELEASE_REPO, &asset.url)?;
        let bytes = self
            .fetch_with_progress(
                source,
                RELEASE_REPO,
                "releases/download/",
                &url,
                asset.size,
                |received| on_progress(received, asset.size),
            )
            .await?;
        verify_sha256(bytes.as_slice(), asset.size as u64, &asset.sha256)?;
        Ok(bytes)
    }

    pub async fn plugin_catalog(&self) -> Result<Catalog, Error> {
        let mut last_error = None;
        for source in source_order() {
            match self.plugin_catalog_from(source).await {
                Ok(catalog) => return Ok(catalog),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.expect("the update source list is non-empty"))
    }

    async fn plugin_catalog_from(&self, source: UpdateSource) -> Result<Catalog, Error> {
        let (manifest, signature) = self
            .pair(
                source,
                PLUGIN_REPO,
                "releases/download/catalog/",
                "catalog.json",
                "catalog.sig",
            )
            .await?;
        let mut catalog: Catalog = serde_json::from_slice(&manifest)?;
        SigningDomain::Plugin.verify(&catalog.key_id, &manifest, &signature)?;
        catalog.validate()?;
        catalog.source = source;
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
        let source = catalog.source;
        let mut last_error = None;
        for candidate in source_order() {
            if candidate == source {
                match self
                    .download_plugin_from(candidate, plugin, release, id, host)
                    .await
                {
                    Ok(package) => return Ok(package),
                    Err(error) => last_error = Some(error),
                }
            }
        }
        for candidate in source_order() {
            if candidate != source {
                match self
                    .download_plugin_from(candidate, plugin, release, id, host)
                    .await
                {
                    Ok(package) => return Ok(package),
                    Err(error) => last_error = Some(error),
                }
            }
        }
        Err(last_error.expect("the update source list is non-empty"))
    }

    async fn download_plugin_from(
        &self,
        source: UpdateSource,
        plugin: &CatalogPlugin,
        release: &PluginRelease,
        id: &str,
        host: u32,
    ) -> Result<VerifiedPackage, Error> {
        let prefix = release.prefix(id);
        let archive_url = mirror_url(source, PLUGIN_REPO, &release.archive_url)?;
        let package_manifest_url = mirror_url(source, PLUGIN_REPO, &release.package_manifest_url)?;
        let package_sig_url = mirror_url(source, PLUGIN_REPO, &release.package_sig_url)?;
        let archive = self
            .fetch(
                source,
                PLUGIN_REPO,
                &prefix,
                &archive_url,
                release.archive_size,
            )
            .await?;
        let manifest = self
            .fetch(
                source,
                PLUGIN_REPO,
                &prefix,
                &package_manifest_url,
                MAX_FILE_SIZE,
            )
            .await?;
        let signature = self
            .fetch(source, PLUGIN_REPO, &prefix, &package_sig_url, 64)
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
        source: UpdateSource,
        repo: &str,
        prefix: &str,
        payload: &str,
        signature: &str,
    ) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let base = source.asset_base(repo, prefix);
        let manifest = self
            .fetch(
                source,
                repo,
                prefix,
                &format!("{base}{payload}"),
                MAX_FILE_SIZE,
            )
            .await?;
        let signature = self
            .fetch(source, repo, prefix, &format!("{base}{signature}"), 64)
            .await?;
        Ok((manifest, signature))
    }

    async fn fetch(
        &self,
        source: UpdateSource,
        repo: &str,
        prefix: &str,
        asset: &str,
        max: usize,
    ) -> Result<Vec<u8>, Error> {
        self.fetch_with_progress(source, repo, prefix, asset, max, |_| {})
            .await
    }

    async fn fetch_with_progress(
        &self,
        source: UpdateSource,
        repo: &str,
        prefix: &str,
        asset: &str,
        max: usize,
        on_progress: impl FnMut(usize),
    ) -> Result<Vec<u8>, Error> {
        validate_source_url(source, asset, repo, prefix)?;
        let mut url = Url::parse(asset).map_err(|_| TrustError::Url)?;
        let asset_name = url
            .path()
            .rsplit('/')
            .next()
            .ok_or(TrustError::Url)?
            .to_owned();
        for _ in 0..5 {
            let response = self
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
                check_redirect(source, &url, repo, &asset_name)?;
                continue;
            }
            return read_response(response, max, on_progress).await;
        }
        Err(TrustError::Url.into())
    }
}

fn gitee_release_prefix(bytes: &[u8]) -> Result<String, Error> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let release: Release = serde_json::from_slice(bytes)?;
    let version = stable_version(release.tag_name.strip_prefix('v').ok_or(TrustError::Url)?)?;
    Ok(format!("releases/download/v{version}/"))
}

async fn read_response(
    mut response: reqwest::Response,
    max: usize,
    mut on_progress: impl FnMut(usize),
) -> Result<Vec<u8>, Error> {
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
        on_progress(body.len());
    }
    Ok(body)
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

fn validate_source_url(
    source: UpdateSource,
    url: &str,
    repo: &str,
    prefix: &str,
) -> Result<(), Error> {
    match source {
        UpdateSource::GitHub => {
            legion_trust::validate_github_url(url, repo, prefix).map_err(Error::from)
        }
        UpdateSource::Gitee => {
            let expected = source.asset_base(repo, prefix);
            if !url.starts_with(&expected)
                || url[expected.len()..].is_empty()
                || url.contains('?')
                || url.contains('#')
                || !url[expected.len()..].split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && part.bytes().all(|ch| {
                            ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.' | b'+')
                        })
                })
            {
                return Err(TrustError::Url.into());
            }
            Ok(())
        }
        UpdateSource::CloudflareR2 => {
            let expected = source.asset_base(repo, prefix);
            if !url.starts_with(&expected)
                || url[expected.len()..].is_empty()
                || url.contains('?')
                || url.contains('#')
                || !url[expected.len()..].split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && part.bytes().all(|ch| {
                            ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_' | b'.' | b'+')
                        })
                })
            {
                return Err(TrustError::Url.into());
            }
            Ok(())
        }
    }
}

fn check_redirect(
    source: UpdateSource,
    url: &Url,
    repo: &str,
    asset_name: &str,
) -> Result<(), Error> {
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return Err(TrustError::Url.into());
    }
    match source {
        UpdateSource::GitHub => match url.host_str() {
            Some("github.com") if url.path().rsplit('/').next() == Some(asset_name) => {
                validate_github_url(url.as_str(), repo, "releases/download/")?;
            }
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                if url.path().starts_with("/github-production-release-asset/")
                    || url.path().starts_with("/github-production-release-asset-") => {}
            _ => return Err(TrustError::Url.into()),
        },
        UpdateSource::Gitee => {
            let host = url.host_str().ok_or(TrustError::Url)?;
            // Gitee's attachment CDN normalizes filenames to lowercase.
            if !matches!(host, "gitee.com" | "foruda.gitee.com" | "assets.gitee.com")
                || !url
                    .path()
                    .rsplit('/')
                    .next()
                    .is_some_and(|name| name.eq_ignore_ascii_case(asset_name))
            {
                return Err(TrustError::Url.into());
            }
        }
        UpdateSource::CloudflareR2 => {
            if url.host_str() != Some("lrdownload.ccxzwnn.cv")
                || url.path().rsplit('/').next() != Some(asset_name)
                || url.query().is_some()
            {
                return Err(TrustError::Url.into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> serde_json::Value {
        let base = format!("https://github.com/{RELEASE_REPO}/releases");
        json!({
            "schema_version": 1,
            "product": "LegionRust",
            "key_id": "release-test",
            "version": "0.2.0",
            "notes_url": format!("{base}/tag/v0.2.0"),
            "installer": {
                "name": INSTALLER_NAME,
                "url": format!("{base}/download/v0.2.0/{INSTALLER_NAME}"),
                "size": 42,
                "sha256": "0".repeat(64),
            },
        })
    }

    #[test]
    fn accepts_release_preview_and_future_manifest_fields() {
        let mut value = manifest();
        value["published_at"] = json!(" 2026-12-17 ");
        value["summary"] = json!("新增功能\n修复问题");
        value["highlights"] = json!([" 更快的启动 ", " "]);
        value["future"] = json!({"enabled": true});
        let mut manifest: UpdateManifest = serde_json::from_value(value).unwrap();
        assert!(manifest.validate("0.1.0").unwrap());
        let update = Update {
            manifest,
            source: UpdateSource::GitHub,
        };
        assert_eq!(update.published_at(), "2026-12-17");
        assert_eq!(update.summary(), "新增功能\n修复问题");
        assert_eq!(update.highlights(), ["更快的启动"]);
        assert_eq!(update.installer_size(), 42);
        assert!(update.notes_url().ends_with("/tag/v0.2.0"));
    }

    #[test]
    fn defaults_to_an_empty_release_preview() {
        let mut manifest: UpdateManifest = serde_json::from_value(manifest()).unwrap();
        assert!(manifest.validate("0.1.0").unwrap());
        assert!(manifest.published_at.is_empty());
        assert!(manifest.summary.is_empty());
        assert!(manifest.highlights.is_empty());
    }

    #[test]
    fn rejects_release_preview_outside_text_limits() {
        for (field, value) in [
            ("highlights", json!(vec!["项"; 25])),
            ("highlights", json!(["项".repeat(201)])),
            ("highlights", json!(["项\n"])),
            ("published_at", json!("x".repeat(33))),
            ("published_at", json!("2026-12-17\t")),
            ("summary", json!("项".repeat(241))),
            ("summary", json!("项\r\n")),
        ] {
            let mut payload = manifest();
            payload[field] = value;
            let mut manifest: UpdateManifest = serde_json::from_value(payload).unwrap();
            assert!(
                matches!(manifest.validate("0.1.0"), Err(Error::Metadata(_))),
                "{field}"
            );
        }
    }

    #[test]
    fn accepts_github_release_asset_redirects() {
        for target in [
            "https://release-assets.githubusercontent.com/github-production-release-asset/123/asset-id?token=example",
            "https://release-assets.githubusercontent.com/github-production-release-asset-2e65be/123/asset-id?token=example",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/123/asset-id?token=example",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(UpdateSource::GitHub, &url, PLUGIN_REPO, "catalog.json").is_ok(),
                "{url}"
            );
        }
    }

    #[test]
    fn constructs_valid_manifest_and_catalog_paths() {
        for (source, repo, prefix, name, expected) in [
            (
                UpdateSource::GitHub,
                RELEASE_REPO,
                "releases/latest/download/",
                "update.json",
                "https://github.com/wxz0/Legion_Rust/releases/latest/download/update.json",
            ),
            (
                UpdateSource::Gitee,
                RELEASE_REPO,
                "releases/download/v0.1.4/",
                "update.sig",
                "https://gitee.com/cxzwn/Legion_Rust/releases/download/v0.1.4/update.sig",
            ),
            (
                UpdateSource::GitHub,
                PLUGIN_REPO,
                "releases/download/catalog/",
                "catalog.json",
                "https://github.com/wxz0/legion-rust-plugins/releases/download/catalog/catalog.json",
            ),
            (
                UpdateSource::Gitee,
                PLUGIN_REPO,
                "releases/download/catalog/",
                "catalog.sig",
                "https://gitee.com/cxzwn/legion-rust-plugins/releases/download/catalog/catalog.sig",
            ),
            (
                UpdateSource::CloudflareR2,
                RELEASE_REPO,
                "releases/latest/download/",
                "update.json",
                "https://lrdownload.ccxzwnn.cv/releases/latest/download/update.json",
            ),
            (
                UpdateSource::CloudflareR2,
                PLUGIN_REPO,
                "releases/download/catalog/",
                "catalog.sig",
                "https://lrdownload.ccxzwnn.cv/plugins/releases/download/catalog/catalog.sig",
            ),
        ] {
            assert_eq!(
                format!("{}{name}", source.asset_base(repo, prefix)),
                expected
            );
            validate_source_url(source, expected, repo, prefix).unwrap();
        }
    }

    #[test]
    fn gitee_latest_accepts_only_stable_version_tags() {
        assert_eq!(
            gitee_release_prefix(br#"{"tag_name":"v0.1.4"}"#).unwrap(),
            "releases/download/v0.1.4/"
        );
        for tag in ["v1.0.0-rc1", "v1.0.0+test", "0.1.4", "v1.0.0/../other"] {
            assert!(
                gitee_release_prefix(&serde_json::to_vec(&json!({"tag_name":tag})).unwrap())
                    .is_err()
            );
        }
    }

    #[test]
    fn mirrors_canonical_release_urls_to_gitee() {
        let url = mirror_url(
            UpdateSource::Gitee,
            RELEASE_REPO,
            "https://github.com/wxz0/Legion_Rust/releases/download/v0.1.4/Legion-Setup.exe",
        )
        .unwrap();
        assert_eq!(
            url,
            "https://gitee.com/cxzwn/Legion_Rust/releases/download/v0.1.4/Legion-Setup.exe"
        );
    }

    #[test]
    fn mirrors_canonical_release_urls_to_r2() {
        let app = mirror_url(
            UpdateSource::CloudflareR2,
            RELEASE_REPO,
            "https://github.com/wxz0/Legion_Rust/releases/download/v0.1.4/Legion-Setup.exe",
        )
        .unwrap();
        assert_eq!(
            app,
            "https://lrdownload.ccxzwnn.cv/releases/download/v0.1.4/Legion-Setup.exe"
        );
        let plugin = mirror_url(
            UpdateSource::CloudflareR2,
            PLUGIN_REPO,
            "https://github.com/wxz0/legion-rust-plugins/releases/download/catalog/catalog.json",
        )
        .unwrap();
        assert_eq!(
            plugin,
            "https://lrdownload.ccxzwnn.cv/plugins/releases/download/catalog/catalog.json"
        );
    }

    #[test]
    fn release_notes_are_limited_to_the_two_official_repositories() {
        assert!(valid_notes_url(
            "https://github.com/wxz0/Legion_Rust/releases/tag/v0.1.4"
        ));
        assert!(valid_notes_url(
            "https://gitee.com/cxzwn/Legion_Rust/releases/tag/v0.1.4"
        ));
        assert!(!valid_notes_url(
            "https://gitee.com/other/Legion_Rust/releases/tag/v0.1.4"
        ));
        assert!(!valid_notes_url(
            "https://github.com/wxz0/Legion_Rust/releases/tag/v0.1.4/../../other"
        ));
    }

    #[test]
    fn accepts_gitee_release_asset_redirects() {
        for target in [
            "https://gitee.com/cxzwn/Legion_Rust/releases/download/v0.1.4/Legion-Setup.exe",
            "https://assets.gitee.com/releases/Legion-Setup.exe",
            "https://foruda.gitee.com/attach_file/123/legion-setup.exe",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(UpdateSource::Gitee, &url, RELEASE_REPO, "Legion-Setup.exe").is_ok(),
                "{url}"
            );
        }
    }

    #[test]
    fn rejects_redirects_outside_gitee_domains() {
        for target in [
            "https://gitee.com.example.org/releases/Legion-Setup.exe",
            "https://evil.example.org/releases/Legion-Setup.exe",
            "http://gitee.com/releases/Legion-Setup.exe",
            "https://foruda.gitee.com/attach_file/123/other.exe",
            "https://untrusted.gitee.com/attach_file/123/legion-setup.exe",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(UpdateSource::Gitee, &url, RELEASE_REPO, "Legion-Setup.exe")
                    .is_err(),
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
                check_redirect(UpdateSource::GitHub, &url, PLUGIN_REPO, "catalog.json").is_err(),
                "{url}"
            );
        }
    }

    #[test]
    fn accepts_only_r2_redirects_on_the_download_domain() {
        let url =
            Url::parse("https://lrdownload.ccxzwnn.cv/releases/download/v0.1.4/Legion-Setup.exe")
                .unwrap();
        assert!(
            check_redirect(
                UpdateSource::CloudflareR2,
                &url,
                RELEASE_REPO,
                "Legion-Setup.exe"
            )
            .is_ok()
        );
        for target in [
            "https://lrdownload.ccxzwnn.cv/releases/download/v0.1.4/other.exe",
            "https://evil.example.org/releases/download/v0.1.4/Legion-Setup.exe",
            "http://lrdownload.ccxzwnn.cv/releases/download/v0.1.4/Legion-Setup.exe",
        ] {
            let url = Url::parse(target).unwrap();
            assert!(
                check_redirect(
                    UpdateSource::CloudflareR2,
                    &url,
                    RELEASE_REPO,
                    "Legion-Setup.exe"
                )
                .is_err(),
                "{url}"
            );
        }
    }
}
