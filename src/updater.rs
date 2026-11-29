//! Updates from GitHub releases, signed, for Windows, macOS and Linux.
//!
//! The release workflow attaches `latest.json` to every release: the version, the notes and
//! one download per platform (`windows-x86_64`, `macos-aarch64`, `macos-x86_64`,
//! `linux-x86_64`), each with a minisign signature. The app asks for it under
//! `releases/latest/download/`, which only ever points at a published release, so a draft
//! reaches nobody until it is published by hand.
//!
//! Downloads are checked against the public key in `resources/update-key.pub` and refused
//! if they were not signed with the matching private key. Installing is done by
//! [cargo-packager's updater](https://github.com/crabnebula-dev/cargo-packager) (a port of
//! Tauri's): on Windows it runs the new NSIS installer, which closes the app and starts it
//! again; on macOS it swaps the `.app` bundle; on Linux it replaces the AppImage.

use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use anyhow::{Context as _, Result};
use cargo_packager_updater::{Config, Update, UpdaterBuilder, WindowsConfig, WindowsUpdateInstallMode, url::Url};
use semver::Version;

const MANIFEST_URL: &str = "https://github.com/MosesCommitsFraud/YTM/releases/latest/download/latest.json";
/// All versions, for the link in Settings.
pub const RELEASES_PAGE: &str = "https://github.com/MosesCommitsFraud/YTM/releases";
/// The public half of the signing key; the private half is the `YTM_UPDATE_KEY` secret.
const PUBLIC_KEY: &str = include_str!("../resources/update-key.pub");

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub page_url: String,
    /// The release notes as written on GitHub.
    pub notes: Option<String>,
    /// When it came out, as `YYYY-MM-DD`.
    pub date: Option<String>,
    update: Arc<Update>,
}

/// A downloaded, verified update, ready to install.
#[derive(Clone)]
pub struct Downloaded {
    release: Release,
    bytes: Arc<Vec<u8>>,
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

pub fn current_version() -> Version {
    // Debug builds can pretend to be older, to see how an update is offered.
    #[cfg(debug_assertions)]
    if let Some(version) = std::env::var("YTM_PRETEND_VERSION").ok().and_then(|v| Version::parse(&v).ok()) {
        return version;
    }
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is valid semver")
}

/// The newest published release, if it is newer than this build. Blocks: call it off the
/// main thread.
pub fn check() -> Result<Option<Release>> {
    let config = Config {
        endpoints: vec![Url::parse(MANIFEST_URL)?],
        pubkey: PUBLIC_KEY.trim().to_string(),
        // A progress bar and no questions; the installer starts the app again when done.
        windows: Some(WindowsConfig { installer_args: None, install_mode: Some(WindowsUpdateInstallMode::Passive) }),
    };
    let updater = UpdaterBuilder::new(current_version(), config)
        .header("User-Agent", concat!("YTM/", env!("CARGO_PKG_VERSION")))?
        .build()
        .context("setting up the updater")?;
    let Some(update) = updater.check().context("looking for a new version")? else { return Ok(None) };
    let version = Version::parse(update.version.trim_start_matches('v')).context("the new version is not a version number")?;
    Ok(Some(Release {
        page_url: format!("{RELEASES_PAGE}/tag/v{version}"),
        version,
        notes: update.body.clone().filter(|b| !b.trim().is_empty()),
        date: update.date.map(|d| format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())),
        update: Arc::new(update),
    }))
}

/// Downloads the release and checks its signature. Blocks: call it off the main thread.
pub fn download(release: Release, progress: Arc<Progress>) -> Result<Downloaded> {
    let bytes = release
        .update
        .download_extended(
            |chunk, total| {
                if let Some(total) = total {
                    progress.total.store(total, Ordering::Relaxed);
                }
                progress.received.fetch_add(chunk as u64, Ordering::Relaxed);
            },
            || {},
        )
        .context("downloading or verifying the update")?;
    Ok(Downloaded { release, bytes: Arc::new(bytes) })
}

/// Installs the update and starts the new version; the caller quits right after. On
/// Windows the installer takes over and this process ends here.
pub fn install_and_restart(downloaded: &Downloaded) -> Result<()> {
    downloaded
        .release
        .update
        .install((*downloaded.bytes).clone())
        .context("installing the update")?;
    // An AppImage runs from a temporary mount of the old image; start the image itself.
    let exe = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from).map_or_else(std::env::current_exe, Ok)?;
    std::process::Command::new(exe).arg(crate::instance::AFTER_UPDATE_ARG).spawn()?;
    Ok(())
}

/// The release notes as short points: list lines become one point each, and a line that
/// lists several changes separated by "; " is split up. Notes without a list stay as they are.
pub fn changes(notes: Option<&str>) -> Vec<String> {
    let Some(notes) = notes else { return Vec::new() };
    let mut out = Vec::new();
    for line in notes.lines().map(str::trim) {
        let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) else { continue };
        // Written notes lead each point with its gist in bold: that is the point.
        if let Some(gist) = item.strip_prefix("**").and_then(|rest| rest.split_once("**")).map(|(gist, _)| gist) {
            push_point(&mut out, gist);
            continue;
        }
        // GitHub's generated notes end each line with "by @someone in <link>".
        let item = item.split(" by @").next().unwrap_or(item);
        let plain = item.replace("**", "").replace(['`', '*'], "");
        // A longer point keeps its first sentence.
        let first = plain.split(". ").next().unwrap_or(&plain);
        for part in first.split("; ") {
            push_point(&mut out, part);
        }
    }
    if out.is_empty() {
        let text: Vec<&str> = notes.lines().filter(|l| !l.trim_start().starts_with('#')).collect();
        let text = text.join("\n").trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
    }
    out
}

/// One change, without its full stop and with a capital first letter.
fn push_point(out: &mut Vec<String>, text: &str) {
    let text = text.trim().trim_end_matches(['.', ':']);
    let mut chars = text.chars();
    if let Some(first) = chars.next() {
        out.push(first.to_uppercase().chain(chars).collect());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_notes_into_points() {
        let notes = "## Changes\n- add artist pages; fix the queue.\n* lyrics";
        assert_eq!(changes(Some(notes)), vec!["Add artist pages", "Fix the queue", "Lyrics"]);
        assert_eq!(changes(Some("# Title\nJust text")), vec!["Just text"]);
    }

    #[test]
    fn written_notes_shrink_to_their_gist() {
        let notes = "## New\n- **Related.** A new button opens it.\n- The `icons` were missing. They are back.";
        assert_eq!(changes(Some(notes)), vec!["Related", "The icons were missing"]);
    }

    #[test]
    fn public_key_is_present() {
        assert!(PUBLIC_KEY.trim().len() > 40);
    }

    #[test]
    fn this_platform_has_an_update_target() {
        let target = cargo_packager_updater::target().expect("a supported platform");
        assert!(["windows-x86_64", "macos-aarch64", "macos-x86_64", "linux-x86_64"].contains(&target.as_str()));
    }
}

