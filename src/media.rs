//! System media controls: media keys, the Windows media overlay, MPRIS on Linux.

use std::time::Duration;

use futures::channel::mpsc;
use raw_window_handle::RawWindowHandle;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};

use crate::api::Track;

pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    SeekTo(f64),
}

pub struct SystemMedia {
    controls: MediaControls,
}

impl SystemMedia {
    /// Registers with the OS. Returns the controls and the commands they send.
    pub fn new(window: &gpui_kit::Window) -> Option<(Self, mpsc::UnboundedReceiver<MediaCommand>)> {
        let hwnd = match raw_window_handle::HasWindowHandle::window_handle(window).ok()?.as_raw() {
            #[cfg(target_os = "windows")]
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as *mut std::ffi::c_void),
            _ => None,
        };
        let config = PlatformConfig {
            display_name: "YTM",
            dbus_name: "ytm",
            hwnd,
        };
        let mut controls = match MediaControls::new(config) {
            Ok(controls) => controls,
            Err(err) => {
                log::warn!("media controls unavailable: {err:?}");
                return None;
            }
        };
        let (tx, rx) = mpsc::unbounded();
        let attached = controls.attach(move |event| {
            let command = match event {
                MediaControlEvent::Play => MediaCommand::Play,
                MediaControlEvent::Pause => MediaCommand::Pause,
                MediaControlEvent::Toggle => MediaCommand::Toggle,
                MediaControlEvent::Next => MediaCommand::Next,
                MediaControlEvent::Previous => MediaCommand::Previous,
                MediaControlEvent::SetPosition(MediaPosition(position)) => MediaCommand::SeekTo(position.as_secs_f64()),
                _ => return,
            };
            let _ = tx.unbounded_send(command);
        });
        if let Err(err) = attached {
            log::warn!("media controls could not attach: {err:?}");
            return None;
        }
        Some((Self { controls }, rx))
    }

    pub fn set_track(&mut self, track: &Track, duration: f64) {
        let metadata = MediaMetadata {
            title: Some(&track.title),
            artist: Some(&track.artists),
            album: track.album.as_deref(),
            cover_url: track.thumbnail.as_deref(),
            duration: (duration > 0.).then(|| Duration::from_secs_f64(duration)),
        };
        if let Err(err) = self.controls.set_metadata(metadata) {
            log::debug!("media metadata: {err:?}");
        }
    }

    pub fn set_playing(&mut self, playing: bool, position: f64) {
        let progress = Some(MediaPosition(Duration::from_secs_f64(position.max(0.))));
        let playback = if playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        };
        if let Err(err) = self.controls.set_playback(playback) {
            log::debug!("media playback: {err:?}");
        }
    }
}
