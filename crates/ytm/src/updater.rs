//! Updates from GitHub releases.
//!
//! A release counts when it carries the `ytm-windows-x64.zip` asset that the
//! release workflow builds; the old Electron releases do not, so they are ignored.
//! Installing swaps the running executable in place; the new version runs after a restart.

use std::{
    io::Read as _,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::AsyncReadExt as _;
use gpui_kit::http_client::{AsyncBody, HttpClient, HttpRequestExt as _, Method, RedirectPolicy, Request};
use semver::Version;
use serde::Deserialize;

const RELEASES_URL: &str = "https://api.github.com/repos/MosesCommitsFraud/YTM/releases?per_page=30";
/// All versions, for the link in Settings.
pub const RELEASES_PAGE: &str = "https://github.com/MosesCommitsFraud/YTM/releases";
const ASSET_NAME: &str = "ytm-windows-x64.zip";
const EXE_NAME: &str = "ytm.exe";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub page_url: String,
    /// The release notes as written on GitHub.
    pub notes: Option<String>,
    /// When it came out, as `YYYY-MM-DD`.
    pub date: Option<String>,
    asset_url: String,
}

/// How far a download has come; `total` is 0 while the size is unknown.
#[derive(Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub total: AtomicU64,
}

impl Progress {
    /// 0..1, or `None` while the size is unknown.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| (self.received.load(Ordering::Relaxed) as f32 / total as f32).min(1.))
    }
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
    draft: bool,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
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
    fetch_with_progress(client, url, accept, None).await
}

async fn fetch_with_progress(
    client: &Arc<dyn HttpClient>,
    url: &str,
    accept: &str,
    progress: Option<&Progress>,
) -> Result<Vec<u8>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header("Accept", accept)
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::empty())?;
    let mut response = client.send(request).await?;
    let status = response.status();
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if let Some(progress) = progress {
        progress.total.store(total, Ordering::Relaxed);
    }
    let mut body = Vec::with_capacity(total as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = response.body_mut().read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
        if let Some(progress) = progress {
            progress.received.store(body.len() as u64, Ordering::Relaxed);
        }
    }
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
                notes: r.body.filter(|b| !b.trim().is_empty()),
                date: r.published_at.map(|d| d.chars().take(10).collect()),
                asset_url: asset.browser_download_url,
            })
        })
        .filter(|r| r.version > *current)
        .max_by(|a, b| a.version.cmp(&b.version)))
}

/// Downloads the release and replaces the running executable with it.
pub async fn install(client: Arc<dyn HttpClient>, release: Release, progress: Arc<Progress>) -> Result<()> {
    let archive = fetch_with_progress(&client, &release.asset_url, "application/octet-stream", Some(&progress)).await?;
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

/// The release notes as short points: list lines become one point each, and a line that
/// lists several changes separated by "; " is split up. Notes without a list stay as they are.
pub fn changes(notes: Option<&str>) -> Vec<String> {
    let Some(notes) = notes else { return Vec::new() };
    let mut out = Vec::new();
    for line in notes.lines().map(str::trim) {
        let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) else { continue };
        // GitHub's generated notes end each line with "by @someone in <link>".
        let item = item.split(" by @").next().unwrap_or(item);
        for part in item.split("; ") {
            let part = part.trim().trim_end_matches('.');
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_uppercase().chain(chars).collect());
            }
        }
    }
    if out.is_empty() {
        let text: Vec<&str> = notes.lines().filter(|l| !l.trim_start().starts_with('#')).collect();
        let text = text.join("
").trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
    }
    out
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
    fn splits_notes_into_points() {
        let notes = "## Changes
- add artist pages; fix the queue.
* lyrics";
        assert_eq!(changes(Some(notes)), vec!["Add artist pages", "Fix the queue", "Lyrics"]);
        assert_eq!(changes(Some("# Title
Just text")), vec!["Just text"]);
    }

    #[test]
    fn nothing_when_up_to_date() {
        let current = Version::parse("2.0.0-alpha.2").unwrap();
        assert!(newest_release(ANSWER.as_bytes(), &current).unwrap().is_none());
    }
}
