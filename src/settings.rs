//! Small user preferences kept between starts.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Off,
    /// Start the queue over when it ends.
    All,
    /// Play the current song again.
    One,
}

impl Repeat {
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        }
    }
}

/// How big the sidebar's rows, covers and text are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum SidebarSize {
    Kompakt,
    #[default]
    Normal,
    Gross,
}

impl SidebarSize {
    pub const ALL: [SidebarSize; 3] = [SidebarSize::Kompakt, SidebarSize::Normal, SidebarSize::Gross];

    pub fn name(self) -> &'static str {
        match self {
            SidebarSize::Kompakt => crate::i18n::t("Kompakt"),
            SidebarSize::Normal => crate::i18n::t("Normal"),
            SidebarSize::Gross => crate::i18n::t("Groß"),
        }
    }
}

/// Where the main window was, in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: u32,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub window: Option<SavedWindow>,
    /// Show the current song in Discord.
    pub discord: bool,
    /// Look for new versions at start and every six hours.
    pub auto_update: bool,
    /// Pick up the last queue and position at start.
    pub resume_session: bool,
    /// Show the song in the Windows media overlay and take the media keys.
    pub system_media: bool,
    /// Mod: remove ads from the player's data, skip the rest.
    pub adblock: bool,
    /// Mod: when the queue ends, keep playing similar songs.
    pub autoplay: bool,
    /// Mod: time-synced lyrics from LRCLIB, highlighted while the song plays.
    pub synced_lyrics: bool,
    /// Mod: previous, play/pause and next in the taskbar preview.
    pub taskbar_buttons: bool,
    /// Where downloads go; the Music folder when unset.
    pub download_dir: Option<std::path::PathBuf>,
    /// The sidebar shows icons only.
    pub sidebar_collapsed: bool,
    pub sidebar_size: SidebarSize,
    /// The playing song's cover, blurred, tinting the top of the content (dark themes).
    pub ambient: bool,
    /// The same on light themes, where it is off at first.
    pub ambient_light: bool,
    /// Index into palette::THEMES.
    pub theme: usize,
    /// Folders the user sorts playlists into. YouTube Music has none, so they live here.
    pub folders: Vec<PlaylistFolder>,
    /// Playlists pinned on top of the sidebar, in this order (browse ids).
    pub pinned_playlists: Vec<String>,
    /// The order the user gave the sidebar's other playlists; ones not in it come first.
    pub playlist_order: Vec<String>,
    /// A Windows notification when a new song starts while the app is in the background.
    pub notifications: bool,
    /// Volume on a cubic curve, so each step of the slider sounds alike; on by default.
    pub exponential_volume: bool,
    /// The curve became the default; set once the stored volume was carried over to it.
    /// Missing in older files, so it reads as false there (not the struct default).
    #[serde(default)]
    pub volume_curve: bool,
    pub always_on_top: bool,
    pub start_with_windows: bool,
    /// The page the app opens on: "home", "explore", "library" or "liked".
    pub start_page: String,
    /// The language of the app and of YouTube Music's own texts.
    pub language: crate::i18n::Language,
}

/// A folder in the sidebar holding some of the user's playlists, by browse id.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaylistFolder {
    pub id: u64,
    pub name: String,
    pub playlists: Vec<String>,
    pub open: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 100,
            shuffle: false,
            repeat: Repeat::Off,
            window: None,
            discord: false,
            auto_update: true,
            resume_session: true,
            system_media: true,
            adblock: true,
            autoplay: true,
            synced_lyrics: true,
            taskbar_buttons: true,
            download_dir: None,
            sidebar_collapsed: false,
            sidebar_size: SidebarSize::default(),
            ambient: true,
            ambient_light: false,
            theme: 0,
            folders: Vec::new(),
            pinned_playlists: Vec::new(),
            playlist_order: Vec::new(),
            notifications: true,
            exponential_volume: true,
            volume_curve: true,
            always_on_top: false,
            start_with_windows: false,
            start_page: "home".into(),
            language: crate::i18n::Language::default(),
        }
    }
}

fn data_file(name: &str) -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("YTM").join(name)
}

fn path() -> PathBuf {
    data_file("settings.json")
}

fn write(path: &PathBuf, text: String) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

/// The queue and position when the app last closed, so it can pick up there.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub queue: Vec<crate::api::Track>,
    pub index: Option<usize>,
    pub playlist_id: Option<String>,
    pub radio: bool,
    pub position: f64,
}

impl Session {
    pub fn load() -> Self {
        std::fs::read_to_string(data_file("session.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let text = serde_json::to_string(self).unwrap_or_default();
        if let Err(err) = write(&data_file("session.json"), text) {
            log::warn!("could not save the session: {err}");
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let mut settings: Self = std::fs::read_to_string(path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // Settings from before the curve was the default: switch it on and keep the
        // loudness the same, so nobody gets a sudden quiet (or loud) song.
        if !settings.volume_curve {
            if !settings.exponential_volume {
                let linear = settings.volume.min(100) as f64 / 100.;
                settings.volume = (linear.cbrt() * 100.).round() as u32;
            }
            settings.exponential_volume = true;
            settings.volume_curve = true;
            settings.save();
        }
        settings
    }

    pub fn save(&self) {
        if let Err(err) = write(&path(), serde_json::to_string_pretty(self).unwrap_or_default()) {
            log::warn!("could not save settings: {err}");
        }
    }
}
