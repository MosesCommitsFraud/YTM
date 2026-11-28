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
        std::fs::read_to_string(path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Err(err) = write(&path(), serde_json::to_string_pretty(self).unwrap_or_default()) {
            log::warn!("could not save settings: {err}");
        }
    }
}
