//! The hidden YouTube Music page that plays audio and answers API calls.
//!
//! The page is a WebView2 child of the main window. It is invisible except while
//! the user signs in or confirms a consent page. All communication goes through
//! `bridge.js`.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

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
pub const LOGOUT_URL: &str = "https://accounts.google.com/Logout?continue=https%3A%2F%2Fmusic.youtube.com%2F";
pub const LOGIN_URL: &str =
    "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

/// Mod switches the page script reads when it loads.
#[derive(Clone, Debug, serde::Serialize)]
pub struct PageConfig {
    pub adblock: bool,
    #[serde(rename = "exponentialVolume")]
    pub exponential_volume: bool,
    /// The language YouTube Music answers in ("de", "en").
    pub language: &'static str,
    /// Self-test only: decline Google's cookie consent page by itself, so a fresh test
    /// profile reaches the music without anyone clicking.
    #[serde(rename = "declineConsent")]
    pub decline_consent: bool,
}

impl PageConfig {
    fn from_settings() -> Self {
        let settings = crate::settings::Settings::load();
        Self {
            adblock: settings.adblock,
            exponential_volume: settings.exponential_volume,
            language: settings.language.code(),
            decline_consent: std::env::var_os("YTM_SELFTEST").is_some(),
        }
    }
}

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
    Notice {
        text: String,
    },
}

pub enum BridgeEvent {
    /// The music page finished loading. `logged_in` says whether a Google account is signed in.
    Ready { logged_in: bool },
    /// The page left music.youtube.com (sign-in, consent, ...).
    ForeignPage { host: String },
    State(PlayerState),
    Ended,
    /// A message the page showed, e.g. that the account plays on another device.
    Notice(String),
}

/// How long an API call may take before it fails.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the page may take to load before it is loaded again.
const LOAD_TIMEOUT: Duration = Duration::from_secs(60);

struct PendingCall {
    sender: oneshot::Sender<Result<Value>>,
    started: Instant,
    /// The script that sends it, to send it once more if the page reloads meanwhile.
    script: String,
    resent: bool,
}

pub struct Bridge {
    webview: Entity<WebView>,
    ready: bool,
    /// The page is on a Google sign-in or consent page, where it waits for the user.
    foreign: bool,
    /// When the current page started loading, or when it last answered anything.
    last_sign_of_life: Instant,
    next_id: u64,
    pending: HashMap<u64, PendingCall>,
    /// Scripts waiting for the page to become ready, with the API call id they answer.
    queued: Vec<(Option<u64>, String)>,
    _listener: Task<()>,
    _watchdog: Task<()>,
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
            .with_initialization_script(format!(
                "window.__ytmConfig = {};",
                serde_json::to_string(&PageConfig::from_settings()).unwrap_or_else(|_| "{}".into())
            ))
            .with_initialization_script(BRIDGE_JS)
            .with_ipc_handler(move |request| {
                let _ = tx.unbounded_send(request.into_body());
            });

        #[cfg(target_os = "windows")]
        let builder = {
            use wry::WebViewBuilderExtWindows as _;
            // Hidden pages would otherwise get their timers throttled to once a minute.
            builder.with_additional_browser_args(
                // HardwareMediaKeyHandling: the page must not show up in the Windows media
                // overlay or take the media keys itself; the app does that and keeps the queue.
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,HardwareMediaKeyHandling \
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

        let watchdog = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(10)).await;
            if this.update(cx, |this, cx| this.check_health(cx)).is_err() {
                break;
            }
        });

        Self {
            webview,
            ready: false,
            foreign: false,
            last_sign_of_life: Instant::now(),
            next_id: 1,
            pending: HashMap::new(),
            queued: Vec::new(),
            _listener: listener,
            _watchdog: watchdog,
        }
    }

    /// Fails calls the page never answered, and loads the page again when it stopped
    /// answering altogether or never finished loading.
    fn check_health(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let queued: Vec<u64> = self.queued.iter().filter_map(|(id, _)| *id).collect();
        let expired: Vec<u64> = self
            .pending
            .iter()
            .filter(|(id, call)| !queued.contains(id) && now - call.started > CALL_TIMEOUT)
            .map(|(id, _)| *id)
            .collect();
        for id in &expired {
            if let Some(call) = self.pending.remove(id) {
                let _ = call.sender.send(Err(anyhow!(crate::i18n::t("YouTube Music hat nicht geantwortet"))));
            }
        }
        if self.foreign {
            return;
        }
        let silent = now - self.last_sign_of_life;
        let stuck_loading = !self.ready && silent > LOAD_TIMEOUT;
        let stopped_answering = self.ready && !expired.is_empty() && silent > CALL_TIMEOUT;
        if stuck_loading || stopped_answering {
            log::warn!("the music page stopped responding; loading it again");
            self.load(HOME_URL, cx);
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
        self.last_sign_of_life = Instant::now();
        self.webview.update(cx, |view, _| view.load_url(url));
    }

    /// Calls already sent to the old page will never be answered: fail them.
    /// Calls still queued are sent once the new page is ready.
    fn page_changed(&mut self) {
        self.ready = false;
        let queued: Vec<u64> = self.queued.iter().filter_map(|(id, _)| *id).collect();
        // A call the old page never answered is sent once more to the new page.
        let mut lost = Vec::new();
        for (id, call) in &mut self.pending {
            if !queued.contains(id) && !call.resent {
                call.resent = true;
                lost.push((Some(*id), call.script.clone()));
            }
        }
        self.queued.extend(lost);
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
        if !matches!(message, PageMessage::Debug { .. }) {
            self.last_sign_of_life = Instant::now();
        }
        match message {
            PageMessage::Ready { logged_in } => {
                self.foreign = false;
                // A fresh page cannot answer calls started on the previous one.
                self.page_changed();
                self.ready = true;
                for (id, script) in std::mem::take(&mut self.queued) {
                    // The call's time starts when it reaches the page.
                    if let Some(call) = id.and_then(|id| self.pending.get_mut(&id)) {
                        call.started = Instant::now();
                    }
                    self.eval(&script, cx);
                }
                cx.emit(BridgeEvent::Ready { logged_in });
            }
            PageMessage::Page { host } => {
                self.page_changed();
                self.foreign = true;
                cx.emit(BridgeEvent::ForeignPage { host });
            }
            // An answer from the old page for a call already waiting to go to the new one.
            PageMessage::Api { id, .. } if self.queued.iter().any(|(queued, _)| *queued == Some(id)) => {}
            // "Failed to fetch" while the page navigates: send it once more to the next page.
            PageMessage::Api { id, ok: false, status: 0, .. }
                if self.pending.get(&id).is_some_and(|call| !call.resent) =>
            {
                if let Some(call) = self.pending.get_mut(&id) {
                    call.resent = true;
                    let script = call.script.clone();
                    self.command(Some(id), script, cx);
                }
            }
            PageMessage::Api { id, ok, status, body } => {
                let Some(PendingCall { sender, .. }) = self.pending.remove(&id) else { return };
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
            PageMessage::Notice { text } => {
                log::info!("page notice: {text}");
                cx.emit(BridgeEvent::Notice(text));
            }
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
        let endpoint = Value::from(endpoint);
        self.send(&move |id| format!("window.__ytm && window.__ytm.api({id}, {endpoint}, {body});"), cx)
    }

    /// Uploads a picture (base64) to `path` on the page's origin; answers with the upload's JSON.
    pub fn upload_image(
        &mut self,
        path: &str,
        base64: String,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Value>> + use<> {
        let (path, base64) = (Value::from(path), Value::from(base64));
        self.send(&move |id| format!("window.__ytm && window.__ytm.uploadImage({id}, {path}, {base64});"), cx)
    }

    /// Runs a page script that answers with an `api` message carrying its id.
    fn send(
        &mut self,
        script: &dyn Fn(u64) -> String,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Value>> + use<> {
        let id = self.next_id;
        self.next_id += 1;
        let (sender, receiver) = oneshot::channel();
        let script = script(id);
        self.pending.insert(
            id,
            PendingCall {
                sender,
                started: Instant::now(),
                script: script.clone(),
                resent: false,
            },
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

    /// The song the page may move on to by itself; it stops any other.
    pub fn set_next(&mut self, video_id: Option<&str>, cx: &mut Context<Self>) {
        let id = video_id.map(Value::from).unwrap_or(Value::Null);
        self.command(None, format!("window.__ytm && window.__ytm.setNext({id});"), cx);
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.command(None, format!("window.__ytm && window.__ytm.setPaused({paused});"), cx);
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
