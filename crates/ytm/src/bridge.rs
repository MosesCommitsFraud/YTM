//! The hidden YouTube Music page that plays audio and answers API calls.
//!
//! The page is a WebView2 child of the main window. It is invisible except while
//! the user signs in or confirms a consent page. All communication goes through
//! `bridge.js`.

use std::collections::HashMap;

use anyhow::{Context as _, Result, anyhow};
use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
};
use gpui_kit::*;
use gpui_webview::WebView;
use serde::Deserialize;
use serde_json::Value;

const BRIDGE_JS: &str = include_str!("bridge.js");
pub const HOME_URL: &str = "https://music.youtube.com/";
pub const LOGIN_URL: &str =
    "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

/// Playback state as the page reports it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub video_id: Option<String>,
    pub time: f64,
    pub duration: f64,
    pub paused: bool,
    pub buffering: bool,
    pub volume: u32,
    /// An ad plays instead of the song.
    pub ad: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum PageMessage {
    Ready {
        #[serde(rename = "loggedIn")]
        logged_in: bool,
    },
    Page {
        host: String,
    },
    Api {
        id: u64,
        ok: bool,
        status: u16,
        body: String,
    },
    State(PlayerState),
    Ended,
    Navigating,
    Debug {
        info: Value,
    },
}

pub enum BridgeEvent {
    /// The music page finished loading. `logged_in` says whether a Google account is signed in.
    Ready { logged_in: bool },
    /// The page left music.youtube.com (sign-in, consent, ...).
    ForeignPage { host: String },
    State(PlayerState),
    Ended,
}

pub struct Bridge {
    webview: Entity<WebView>,
    ready: bool,
    next_id: u64,
    pending: HashMap<u64, oneshot::Sender<Result<Value>>>,
    /// Scripts waiting for the page to become ready, with the API call id they answer.
    queued: Vec<(Option<u64>, String)>,
    _listener: Task<()>,
}

impl EventEmitter<BridgeEvent> for Bridge {}

impl Bridge {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = mpsc::unbounded::<String>();

        // The WebView2 profile keeps the Google sign-in between starts.
        let data_dir = crate::instance::profile_dir();
        // WebView2 keeps using the context's environment; it lives as long as the app.
        let context: &'static mut wry::WebContext =
            Box::leak(Box::new(wry::WebContext::new(Some(data_dir))));

        let builder = wry::WebViewBuilder::new_with_web_context(context)
            .with_url(HOME_URL)
            .with_autoplay(true)
            .with_devtools(cfg!(debug_assertions))
            .with_initialization_script(BRIDGE_JS)
            .with_ipc_handler(move |request| {
                let _ = tx.unbounded_send(request.into_body());
            });

        #[cfg(target_os = "windows")]
        let builder = {
            use wry::WebViewBuilderExtWindows as _;
            // Hidden pages would otherwise get their timers throttled to once a minute.
            builder.with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
                 --autoplay-policy=no-user-gesture-required \
                 --disable-background-timer-throttling \
                 --disable-renderer-backgrounding \
                 --disable-backgrounding-occluded-windows",
            )
        };

        let webview = cx.new(|cx| {
            let view = WebView::build(builder, window, cx).expect("failed to create the WebView");
            park(&view);
            view
        });

        let listener = cx.spawn(async move |this, cx| {
            while let Some(message) = rx.next().await {
                if this
                    .update(cx, |this, cx| this.handle_message(&message, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        Self {
            webview,
            ready: false,
            next_id: 1,
            pending: HashMap::new(),
            queued: Vec::new(),
            _listener: listener,
        }
    }

    pub fn webview(&self) -> &Entity<WebView> {
        &self.webview
    }

    pub fn show(&self, cx: &mut App) {
        self.webview.update(cx, |view, _| view.show());
    }

    /// Take the page out of sight. It must stay "visible" to WebView2: Chromium stops
    /// playing media in a hidden WebView, so the page is parked outside the window instead.
    pub fn hide(&self, cx: &mut App) {
        self.webview.update(cx, |view, _| park(view));
    }

    pub fn load(&mut self, url: &str, cx: &mut Context<Self>) {
        self.page_changed();
        self.webview.update(cx, |view, _| view.load_url(url));
    }

    /// Calls already sent to the old page will never be answered: fail them.
    /// Calls still queued are sent once the new page is ready.
    fn page_changed(&mut self) {
        self.ready = false;
        let queued: Vec<u64> = self.queued.iter().filter_map(|(id, _)| *id).collect();
        self.pending.retain(|id, _| queued.contains(id));
    }

    fn handle_message(&mut self, message: &str, cx: &mut Context<Self>) {
        let message: PageMessage = match serde_json::from_str(message) {
            Ok(message) => message,
            Err(err) => {
                log::warn!("bad message from page: {err}");
                return;
            }
        };
        match message {
            PageMessage::Ready { logged_in } => {
                // A fresh page cannot answer calls started on the previous one.
                self.page_changed();
                self.ready = true;
                for (_, script) in std::mem::take(&mut self.queued) {
                    self.eval(&script, cx);
                }
                cx.emit(BridgeEvent::Ready { logged_in });
            }
            PageMessage::Page { host } => {
                self.page_changed();
                cx.emit(BridgeEvent::ForeignPage { host });
            }
            PageMessage::Api { id, ok, status, body } => {
                let Some(sender) = self.pending.remove(&id) else { return };
                let result = if ok {
                    serde_json::from_str(&body).context("invalid JSON from YouTube Music")
                } else {
                    Err(anyhow!("YouTube Music answered {status}: {}", truncate(&body, 300)))
                };
                let _ = sender.send(result);
            }
            PageMessage::State(state) => cx.emit(BridgeEvent::State(state)),
            PageMessage::Ended => cx.emit(BridgeEvent::Ended),
            PageMessage::Navigating => self.page_changed(),
            PageMessage::Debug { info } => log::info!("page debug: {info}"),
        }
    }

    fn eval(&self, script: &str, cx: &mut Context<Self>) {
        let script = script.to_string();
        self.webview.update(cx, |view, _| {
            if let Err(err) = view.evaluate_script(&script) {
                log::warn!("evaluate_script failed: {err}");
            }
        });
    }

    /// Run a page command now, or as soon as the page is ready.
    fn command(&mut self, id: Option<u64>, script: String, cx: &mut Context<Self>) {
        if self.ready {
            self.eval(&script, cx);
        } else {
            self.queued.push((id, script));
        }
    }

    /// Call an InnerTube endpoint such as `search` or `browse` through the signed-in page.
    pub fn call(
        &mut self,
        endpoint: &str,
        body: Value,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Value>> + use<> {
        let id = self.next_id;
        self.next_id += 1;
        let (sender, receiver) = oneshot::channel();
        self.pending.insert(id, sender);
        let script = format!(
            "window.__ytm && window.__ytm.api({id}, {}, {});",
            Value::from(endpoint),
            body
        );
        self.command(Some(id), script, cx);
        async move { receiver.await.map_err(|_| anyhow!("request cancelled"))? }
    }

    pub fn play(&mut self, video_id: &str, playlist_id: Option<&str>, cx: &mut Context<Self>) {
        let script = format!(
            "window.__ytm && window.__ytm.play({}, {});",
            Value::from(video_id),
            playlist_id.map(Value::from).unwrap_or(Value::Null)
        );
        self.command(None, script, cx);
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.command(None, "window.__ytm && window.__ytm.toggle();".into(), cx);
    }

    pub fn seek(&mut self, seconds: f64, cx: &mut Context<Self>) {
        self.command(None, format!("window.__ytm && window.__ytm.seek({seconds});"), cx);
    }

    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.command(None, format!("window.__ytm && window.__ytm.setMuted({muted});"), cx);
    }

    pub fn debug(&mut self, cx: &mut Context<Self>) {
        self.command(None, "window.__ytm && window.__ytm.debug();".into(), cx);
    }

    pub fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.command(None, format!("window.__ytm && window.__ytm.setVolume({percent});"), cx);
    }
}

fn park(view: &WebView) {
    // Debug aid: `YTM_WEB_VISIBLE=1` shows the page in a corner of the window instead.
    if std::env::var_os("YTM_WEB_VISIBLE").is_some() {
        return;
    }
    let bounds = wry::Rect {
        position: wry::dpi::LogicalPosition::new(-20000.0, -20000.0).into(),
        size: wry::dpi::LogicalSize::new(480.0, 270.0).into(),
    };
    if let Err(err) = view.set_bounds(bounds) {
        log::warn!("could not park the WebView: {err}");
    }
    if let Err(err) = view.set_visible(true) {
        log::warn!("could not keep the WebView visible: {err}");
    }
}

fn truncate(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}
