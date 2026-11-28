//! Updates from GitHub releases.
//!
//! A release counts when it carries the `ytm-windows-x64.zip` asset that the
//! release workflow builds; the old Electron releases do not, so they are ignored.
//! Installing swaps the running executable in place; the new version runs after a restart.

use std::{io::Read as _, path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::AsyncReadExt as _;
use gpui_kit::http_client::{AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request};
use semver::Version;
use serde::Deserialize;

const RELEASES_URL: &str = "https://api.github.com/repos/MosesCommitsFraud/YTM/releases?per_page=30";
const ASSET_NAME: &str = "ytm-windows-x64.zip";
const EXE_NAME: &str = "ytm.exe";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub page_url: String,
    asset_url: String,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    draft: bool,
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is valid semver")
}

async fn fetch(client: &Arc<dyn HttpClient>, url: &str, accept: &str) -> Result<Vec<u8>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header("Accept", accept)
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let mut response = client.send(request).await?;
    let status = response.status();
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    if !status.is_success() {
        bail!("{url} answered {status}");
    }
    Ok(body)
}

/// The newest release that is newer than this build, if there is one.
pub async fn check(client: Arc<dyn HttpClient>) -> Result<Option<Release>> {
    let body = fetch(&client, RELEASES_URL, "application/vnd.github+json").await?;
    Ok(newest_release(&body, &current_version())?)
}

fn newest_release(body: &[u8], current: &Version) -> Result<Option<Release>> {
    let releases: Vec<GitHubRelease> = serde_json::from_slice(body).context("unexpected answer from GitHub")?;
    Ok(releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.trim_start_matches('v')).ok()?;
            let asset = r.assets.into_iter().find(|a| a.name == ASSET_NAME)?;
            Some(Release {
                version,
                page_url: r.html_url,
                asset_url: asset.browser_download_url,
            })
        })
        .filter(|r| r.version > *current)
        .max_by(|a, b| a.version.cmp(&b.version)))
}

/// Downloads the release and replaces the running executable with it.
pub async fn install(client: Arc<dyn HttpClient>, release: Release) -> Result<()> {
    let archive = fetch(&client, &release.asset_url, "application/octet-stream").await?;
    let exe = extract_exe(&archive)?;
    let staged = staging_path();
    std::fs::write(&staged, exe).with_context(|| format!("writing {}", staged.display()))?;
    self_replace::self_replace(&staged).context("replacing the running executable")?;
    let _ = std::fs::remove_file(&staged);
    Ok(())
}

fn extract_exe(archive: &[u8]) -> Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive)).context("the download is not a zip file")?;
    let mut file = zip
        .by_name(EXE_NAME)
        .map_err(|_| anyhow!("{EXE_NAME} is missing from the download"))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn staging_path() -> PathBuf {
    std::env::temp_dir().join(format!("ytm-update-{}.exe", std::process::id()))
}

/// Starts the (new) executable; the caller quits right after.
pub fn restart() -> Result<()> {
    let exe = std::env::current_exe()?;
    std::process::Command::new(exe).arg(crate::instance::AFTER_UPDATE_ARG).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"[
        {"tag_name": "v1.2.1", "html_url": "https://example.invalid/1", "draft": false, "assets": [{"name": "YouTube-Music-Setup.exe", "browser_download_url": "x"}]},
        {"tag_name": "v2.0.0-alpha.2", "html_url": "https://example.invalid/2", "draft": false, "assets": [{"name": "ytm-windows-x64.zip", "browser_download_url": "a2"}]},
        {"tag_name": "v2.0.0-alpha.3", "html_url": "https://example.invalid/3", "draft": true, "assets": [{"name": "ytm-windows-x64.zip", "browser_download_url": "a3"}]},
        {"tag_name": "v2.0.0-alpha.1", "html_url": "https://example.invalid/0", "draft": false, "assets": [{"name": "ytm-windows-x64.zip", "browser_download_url": "a1"}]}
    ]"#;

    #[test]
    fn picks_newest_published_release_with_asset() {
        let current = Version::parse("2.0.0-alpha.1").unwrap();
        let release = newest_release(ANSWER.as_bytes(), &current).unwrap().unwrap();
        assert_eq!(release.version, Version::parse("2.0.0-alpha.2").unwrap());
        assert_eq!(release.asset_url, "a2");
    }

    #[test]
    fn nothing_when_up_to_date() {
        let current = Version::parse("2.0.0-alpha.2").unwrap();
        assert!(newest_release(ANSWER.as_bytes(), &current).unwrap().is_none());
    }
}
