//! Discord Rich Presence: shows the current song as "Listening to …" in Discord.
//!
//! Discord's IPC is blocking, so it lives on its own thread. The thread connects
//! lazily, retries quietly while Discord is closed, and only sends what changed.

use std::{
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use discord_rich_presence::{
    DiscordIpc, DiscordIpcClient,
    activity::{Activity, ActivityType, Assets, Button, StatusDisplayType, Timestamps},
};

/// The Discord application the old Electron app already used for its presence.
const CLIENT_ID: &str = "1177081335727267940";

#[derive(Clone, Debug, PartialEq)]
pub struct Presence {
    pub video_id: String,
    pub title: String,
    pub artists: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    /// Where in the song playback is, and how long the song is, in seconds.
    pub position: f64,
    pub duration: f64,
}

enum Update {
    Show(Presence),
    Clear,
}

pub struct Discord {
    tx: mpsc::Sender<Update>,
    last: Option<Option<Presence>>,
}

impl Discord {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("discord-presence".into())
            .spawn(move || run(rx))
            .expect("could not start the Discord thread");
        Self { tx, last: None }
    }

    /// Shows a song, or clears the status with `None`. Repeated values are not sent again.
    pub fn set(&mut self, presence: Option<Presence>) {
        if self.last.as_ref() == Some(&presence) {
            return;
        }
        self.last = Some(presence.clone());
        let _ = self.tx.send(match presence {
            Some(presence) => Update::Show(presence),
            None => Update::Clear,
        });
    }
}

impl Drop for Discord {
    fn drop(&mut self) {
        let _ = self.tx.send(Update::Clear);
    }
}

fn run(rx: mpsc::Receiver<Update>) {
    let mut client: Option<DiscordIpcClient> = None;
    let mut wanted: Option<Presence> = None;
    let mut dirty = false;
    loop {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Update::Show(presence)) => {
                wanted = Some(presence);
                dirty = true;
            }
            Ok(Update::Clear) => {
                wanted = None;
                dirty = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(mut client) = client.take() {
                    let _ = client.clear_activity();
                    let _ = client.close();
                }
                return;
            }
        }
        // While Discord is closed, try again on the next tick.
        if client.is_none() && wanted.is_some() {
            let mut fresh = DiscordIpcClient::new(CLIENT_ID);
            if fresh.connect().is_ok() {
                log::info!("connected to Discord");
                client = Some(fresh);
                dirty = true;
            }
        }
        if !dirty {
            continue;
        }
        let Some(connected) = client.as_mut() else { continue };
        let result = match &wanted {
            Some(presence) => connected.set_activity(activity(presence)),
            None => connected.clear_activity(),
        };
        match result {
            Ok(()) => dirty = false,
            Err(err) => {
                log::debug!("Discord went away: {err}");
                client = None;
            }
        }
    }
}

fn activity(presence: &Presence) -> Activity<'_> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.);
    let start = (now - presence.position) as i64;
    let mut timestamps = Timestamps::new().start(start);
    if presence.duration > 0. {
        timestamps = timestamps.end((now - presence.position + presence.duration) as i64);
    }
    let mut assets = Assets::new();
    if let Some(cover) = &presence.cover_url {
        assets = assets.large_image(cover.as_str());
    }
    if let Some(album) = &presence.album {
        assets = assets.large_text(album.as_str());
    }
    Activity::new()
        .activity_type(ActivityType::Listening)
        .status_display_type(StatusDisplayType::State)
        .details(presence.title.as_str())
        .state(presence.artists.as_str())
        .assets(assets)
        .timestamps(timestamps)
        .buttons(vec![Button::new(
            crate::i18n::t("Auf YouTube Music anhören"),
            format!("https://music.youtube.com/watch?v={}", presence.video_id),
        )])
}
