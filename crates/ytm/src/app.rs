//! The main window: sidebar, content, player bar, and the sign-in overlay.

use std::{rc::Rc, time::Duration};

use anyhow::Result;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::{ScrollableElement as _, Scrollbar},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    spinner::Spinner,
};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Selectable as _;
use serde_json::Value;

use crate::api::{self, Collection, CollectionKind, CollectionPage, LikeStatus, Lyrics, SearchResults, Shelf, ShelfItem, Track};
use crate::bridge::{self, Bridge, BridgeEvent, PlayerState};
use crate::media::{MediaCommand, SystemMedia};
use crate::palette as p;
use crate::discord::{Discord, Presence};
use crate::settings::{Repeat, SavedWindow, Session, Settings};
use crate::updater::{self, Release};
use futures::StreamExt as _;

#[derive(Clone, PartialEq)]
enum Route {
    Home,
    Explore,
    Search(String),
    Library,
    Collection(Collection),
    Settings,
}

/// A list of songs as shown on one page, with what clicking them should do.
#[derive(Clone)]
struct TrackList {
    id: &'static str,
    tracks: Rc<Vec<Track>>,
    /// Plays the list as this playlist, so YouTube Music keeps its order.
    playlist_id: Option<String>,
    /// Songs can be removed from the playlist.
    editable: bool,
}

type MenuBuilder = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

fn liked_songs() -> Collection {
    Collection {
        browse_id: api::LIKED_SONGS_ID.into(),
        title: "Lieblingssongs".into(),
        subtitle: String::new(),
        thumbnail: None,
        kind: CollectionKind::Playlist,
    }
}

fn history() -> Collection {
    Collection {
        browse_id: api::HISTORY_ID.into(),
        title: "Verlauf".into(),
        subtitle: "Zuletzt gehört".into(),
        thumbnail: None,
        kind: CollectionKind::Other,
    }
}

enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Overlay {
    /// Google sign-in in the visible page.
    Login,
    /// A consent or other Google page that needs the user before music loads.
    Consent,
}

enum UpdateState {
    Idle,
    Available(Release),
    Installing(Release),
    /// Installed; takes effect after a restart.
    Ready(Release),
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum SidePanel {
    Queue,
    Lyrics,
}

/// Where the queue came from, so "next" can keep going sensibly.
#[derive(Clone, PartialEq)]
enum QueueSource {
    /// A playlist or album: plays its tracks in order.
    List { playlist_id: Option<String> },
    /// A single song: the queue is its radio.
    Radio,
}

pub struct YtmApp {
    bridge: Entity<Bridge>,
    route: Route,
    back_stack: Vec<Route>,
    page_ready: bool,
    signed_in: bool,
    overlay: Option<Overlay>,

    home: Load<Vec<Shelf>>,
    explore: Load<Vec<Shelf>>,
    /// Rows of the open collection page: header, songs, then carousels. Only visible rows render.
    collection_list: ListState,
    library: Load<Rc<Vec<Collection>>>,
    search: Load<Rc<SearchResults>>,
    collection: Load<Rc<CollectionPage>>,

    search_input: Entity<InputState>,
    suggestions: Vec<String>,
    show_suggestions: bool,

    queue: Rc<Vec<Track>>,
    queue_index: Option<usize>,
    queue_source: QueueSource,
    side_panel: Option<SidePanel>,
    /// Lyrics of the current song: `Ready(None)` when it has none.
    lyrics: Load<Option<Lyrics>>,
    /// The inline "new playlist" field, and the song to put in it.
    new_playlist_input: Entity<InputState>,
    creating_playlist: Option<Option<Track>>,

    player: PlayerState,
    like: Option<LikeStatus>,
    progress: Entity<SliderState>,
    volume: Entity<SliderState>,
    seeking: Option<f32>,

    notice: Option<String>,
    /// `YTM_SELFTEST=<query>`: search, play the first song muted, and log what happens.
    selftest: Option<String>,
    selftest_logged: i64,
    selftest_seeked: bool,

    _suggest_task: Task<()>,
    _search_task: Task<()>,
    _collection_task: Task<()>,
    _notice_task: Task<()>,
    _subscriptions: Vec<Subscription>,

    settings: Settings,
    /// The queue in its original order while shuffle is on.
    unshuffled: Option<Rc<Vec<Track>>>,
    focus_handle: FocusHandle,
    system_media: Option<SystemMedia>,
    /// What the OS media overlay last heard: (video id, playing, position bucket).
    media_reported: Option<(String, bool, i64)>,
    /// The song the overlay shows, and whether its duration was known then.
    media_metadata: Option<(String, bool)>,
    _media_task: Task<()>,
    update: UpdateState,
    _update_task: Task<()>,
    _save_window_task: Task<()>,
    discord: Option<Discord>,
    /// What Discord last heard: song, paused, and when the song (virtually) started.
    discord_sent: Option<(String, bool, f64)>,
    /// Where to continue the restored song once it is loaded.
    resume_at: Option<f64>,
    /// Between "sign out" and the music page coming back.
    signing_out: bool,
    /// The song the app last told the page to play, and when.
    play_requested: Option<(String, std::time::Instant)>,
    /// A song the page started on its own, while the app looks up its details.
    adopting: Option<String>,
}

impl YtmApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let bridge = cx.new(|cx| Bridge::new(window, cx));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Songs, Alben, Künstler suchen"));
        let new_playlist_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name der Playlist"));
        let progress = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.001).default_value(0.));
        let settings = Settings::load();
        let initial_volume = settings.volume.min(100);
        let volume = cx.new(|_| SliderState::new().min(0.).max(100.).step(1.).default_value(initial_volume as f32));
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let (system_media, media_task) = match SystemMedia::new(window) {
            Some((media, mut commands)) => {
                let task = cx.spawn(async move |this, cx| {
                    while let Some(command) = commands.next().await {
                        if this.update(cx, |this, cx| this.on_media_command(command, cx)).is_err() {
                            break;
                        }
                    }
                });
                (Some(media), task)
            }
            None => (None, Task::ready(())),
        };

        let subscriptions = vec![
            cx.subscribe_in(&bridge, window, Self::on_bridge_event),
            cx.observe_window_bounds(window, |this, window, cx| this.remember_window(window, cx)),
            cx.subscribe_in(&search_input, window, Self::on_search_input),
            cx.subscribe_in(&new_playlist_input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let title = input.read(cx).value().trim().to_string();
                    if !title.is_empty() {
                        this.create_playlist(title, cx);
                    }
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                    window.focus(&this.focus_handle, cx);
                }
                InputEvent::Blur => {
                    this.creating_playlist = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe_in(&progress, window, |this, _, event: &SliderEvent, _, cx| match event {
                SliderEvent::Change(value) => {
                    this.seeking = Some(value.start());
                    cx.notify();
                }
                SliderEvent::Release(value) => {
                    this.seeking = None;
                    let seconds = value.start() as f64 * this.player.duration;
                    this.bridge.update(cx, |b, cx| b.seek(seconds, cx));
                }
            }),
            cx.subscribe_in(&volume, window, |this, _, event: &SliderEvent, _, cx| {
                let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                let percent = value.start().round() as u32;
                this.player.volume = percent;
                this.bridge.update(cx, |b, cx| b.set_volume(percent, cx));
                if matches!(event, SliderEvent::Release(_)) {
                    this.settings.volume = percent;
                    this.settings.save();
                }
                cx.notify();
            }),
        ];

        let session = Session::load();
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.on_app_quit(|this, _| {
            this.save_session();
            async {}
        }));

        let mut this = Self {
            bridge,
            route: Route::Home,
            back_stack: Vec::new(),
            page_ready: false,
            signed_in: false,
            overlay: None,
            home: Load::Idle,
            explore: Load::Idle,
            collection_list: ListState::new(0, ListAlignment::Top, px(600.)),
            library: Load::Idle,
            search: Load::Idle,
            collection: Load::Idle,
            search_input,
            suggestions: Vec::new(),
            show_suggestions: false,
            queue: Rc::new(Vec::new()),
            queue_index: None,
            queue_source: QueueSource::Radio,
            side_panel: None,
            lyrics: Load::Idle,
            new_playlist_input,
            creating_playlist: None,
            player: PlayerState { volume: initial_volume, paused: true, ..Default::default() },
            settings,
            unshuffled: None,
            focus_handle,
            system_media,
            media_reported: None,
            media_metadata: None,
            _media_task: media_task,
            update: UpdateState::Idle,
            _update_task: Task::ready(()),
            _save_window_task: Task::ready(()),
            discord: None,
            discord_sent: None,
            resume_at: None,
            signing_out: false,
            play_requested: None,
            adopting: None,
            like: None,
            progress,
            volume,
            seeking: None,
            notice: None,
            selftest: std::env::var("YTM_SELFTEST").ok().filter(|q| !q.is_empty()),
            selftest_logged: -1,
            selftest_seeked: false,
            _suggest_task: Task::ready(()),
            _search_task: Task::ready(()),
            _collection_task: Task::ready(()),
            _notice_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.restore_session(session);
        if this.settings.discord {
            this.discord = Some(Discord::start());
        }
        this
    }

    fn restore_session(&mut self, session: Session) {
        let Some(index) = session.index.filter(|i| *i < session.queue.len()) else { return };
        self.queue = Rc::new(session.queue);
        self.queue_index = Some(index);
        self.queue_source = if session.radio {
            QueueSource::Radio
        } else {
            QueueSource::List { playlist_id: session.playlist_id }
        };
        self.player.time = session.position;
        self.resume_at = Some(session.position).filter(|p| *p > 1.);
    }

    fn save_session(&self) {
        // The self-test plays songs nobody chose; keep the user's session.
        if self.selftest.is_some() {
            return;
        }
        let (playlist_id, radio) = match &self.queue_source {
            QueueSource::List { playlist_id } => (playlist_id.clone(), false),
            QueueSource::Radio => (None, true),
        };
        Session {
            queue: (*self.queue).clone(),
            index: self.queue_index,
            playlist_id,
            radio,
            position: self.player.time,
        }
        .save();
    }

    /// Whether the page has the current song loaded, or only the app remembers it.
    fn song_loaded(&self) -> bool {
        self.current().is_some_and(|t| self.player.video_id.as_deref() == Some(t.video_id.as_str()))
    }

    fn set_discord(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.discord = enabled;
        self.settings.save();
        self.discord = enabled.then(Discord::start);
        self.discord_sent = None;
        cx.notify();
    }

    fn set_auto_update(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.auto_update = enabled;
        self.settings.save();
        if enabled {
            self.watch_for_updates(cx);
        } else {
            self._update_task = Task::ready(());
        }
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.signing_out = true;
        self.signed_in = false;
        self.library = Load::Idle;
        self.bridge.update(cx, |b, cx| b.load(bridge::LOGOUT_URL, cx));
        self.show_notice("Abmelden …", cx);
    }

    /// Discord hears about a new song, pause/resume, and seeks; not every tick.
    fn report_to_discord(&mut self) {
        let Some(discord) = self.discord.as_mut() else { return };
        let track = self.queue.get(self.queue_index.unwrap_or(usize::MAX)).cloned();
        let playing = !self.player.paused && !self.player.ad;
        let Some(track) = track.filter(|_| playing && self.player.duration > 0.) else {
            if self.discord_sent.as_ref().is_some_and(|(_, paused, _)| !paused) || self.discord_sent.is_none() {
                discord.set(None);
                self.discord_sent = Some((String::new(), true, 0.));
            }
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.);
        let started = now - self.player.time;
        let unchanged = self
            .discord_sent
            .as_ref()
            .is_some_and(|(id, paused, at)| *id == track.video_id && !paused && (at - started).abs() < 3.);
        if unchanged {
            return;
        }
        discord.set(Some(Presence {
            video_id: track.video_id.clone(),
            title: track.title.clone(),
            artists: track.artists.clone(),
            album: track.album.clone(),
            cover_url: track.thumbnail.clone(),
            position: self.player.time,
            duration: self.player.duration,
        }));
        self.discord_sent = Some((track.video_id, false, started));
    }

    // ---- bridge ----------------------------------------------------------

    fn request(
        &mut self,
        (endpoint, body): (&str, Value),
        cx: &mut Context<Self>,
    ) -> impl Future<Output = Result<Value>> + use<> {
        self.bridge.update(cx, |b, cx| b.call(endpoint.as_ref(), body, cx))
    }

    fn on_bridge_event(&mut self, _: &Entity<Bridge>, event: &BridgeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BridgeEvent::Ready { logged_in } => {
                log::info!("music page ready, signed in: {logged_in}");
                let first_load = !self.page_ready;
                self.signing_out = false;
                let changed = *logged_in != self.signed_in;
                self.page_ready = true;
                self.signed_in = *logged_in;
                if self.overlay.is_some() {
                    self.overlay = None;
                    self.bridge.update(cx, |b, cx| b.hide(cx));
                }
                if first_load || changed {
                    self.load_home(cx);
                    self.load_library(cx);
                }
                if first_load && self.settings.auto_update && std::env::var_os("YTM_NO_UPDATE").is_none() {
                    self.watch_for_updates(cx);
                }
                if first_load {
                    if let Some(query) = self.selftest.clone() {
                        self.player.volume = 0;
                        self.bridge.update(cx, |b, cx| b.set_muted(true, cx));
                        cx.spawn(async move |this, cx| loop {
                            cx.background_executor().timer(Duration::from_secs(4)).await;
                            if this
                                .update(cx, |this, cx| this.bridge.update(cx, |b, cx| { b.set_muted(true, cx); b.debug(cx) }))
                                .is_err()
                            {
                                break;
                            }
                        })
                        .detach();
                        self.load_explore(cx);
                        self.navigate(Route::Search(query.clone()), cx);
                        let request = self.request(api::suggestions_request(&query[..query.len().min(4)]), cx);
                        cx.spawn(async move |_, _| match request.await {
                            Ok(value) => log::info!("selftest suggestions: {:?}", api::parse_suggestions(&value)),
                            Err(err) => log::warn!("selftest suggestions failed: {err:#}"),
                        })
                        .detach();
                    }
                }
                // Keep the user's volume across page reloads.
                let volume = self.player.volume;
                self.bridge.update(cx, |b, cx| b.set_volume(volume, cx));
            }
            BridgeEvent::ForeignPage { host } if self.signing_out => {
                log::info!("signing out via {host}");
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(1500)).await;
                    this.update(cx, |this, cx| this.bridge.update(cx, |b, cx| b.load(bridge::HOME_URL, cx))).ok();
                })
                .detach();
            }
            BridgeEvent::ForeignPage { host } => {
                log::info!("page left music.youtube.com: {host}");
                if self.overlay.is_none() {
                    self.overlay = Some(if host.contains("accounts.google") { Overlay::Login } else { Overlay::Consent });
                    self.bridge.update(cx, |b, cx| b.show(cx));
                }
            }
            BridgeEvent::State(state) => {
                if self.selftest.is_some() && (state.time as i64) / 5 != self.selftest_logged {
                    self.selftest_logged = (state.time as i64) / 5;
                    log::info!(
                        "selftest state: video {:?} {:.1}/{:.1}s paused={} volume={} ad={}",
                        state.video_id, state.time, state.duration, state.paused, state.volume, state.ad
                    );
                }
                if self.selftest.is_some() && !self.selftest_seeked && !state.ad && state.time > 6. && state.duration > 20. {
                    self.selftest_seeked = true;
                    let target = state.duration - 4.;
                    log::info!("selftest: jumping to {target:.0}s to test the next song");
                    self.bridge.update(cx, |b, cx| b.seek(target, cx));
                }
                self.player = state.clone();
                if let Some(position) = self.resume_at {
                    if self.song_loaded() && state.duration > 0. && !state.ad {
                        self.resume_at = None;
                        self.bridge.update(cx, |b, cx| b.seek(position, cx));
                    }
                }
                self.follow_page(cx);
                self.report_to_system(cx);
                self.report_to_discord();
                if self.seeking.is_none() {
                    let fraction = if state.duration > 0. { (state.time / state.duration) as f32 } else { 0. };
                    self.progress.update(cx, |s, cx| s.set_value(fraction, window, cx));
                }
            }
            BridgeEvent::Ended if self.resume_at.is_some() => {}
            BridgeEvent::Ended => {
                log::info!("song ended, queue position {:?} of {}", self.queue_index, self.queue.len());
                if self.settings.repeat == Repeat::One {
                    self.play_current(cx);
                } else {
                    self.next(cx);
                }
            }
        }
        cx.notify();
    }

    /// Saves the window's place half a second after it stops moving.
    fn remember_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (bounds, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(bounds) => (bounds, false),
            WindowBounds::Maximized(bounds) => (bounds, true),
            WindowBounds::Fullscreen(_) => return,
        };
        let saved = SavedWindow {
            x: bounds.origin.x.into(),
            y: bounds.origin.y.into(),
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
            maximized,
        };
        self._save_window_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            this.update(cx, |this, _| {
                if this.settings.window != Some(saved) {
                    this.settings.window = Some(saved);
                    this.settings.save();
                }
            })
            .ok();
        });
    }

    fn show_notice(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.notice = Some(message.into());
        self._notice_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    // ---- sign-in ---------------------------------------------------------

    fn sign_in(&mut self, cx: &mut Context<Self>) {
        self.overlay = Some(Overlay::Login);
        self.bridge.update(cx, |b, cx| {
            b.load(bridge::LOGIN_URL, cx);
            b.show(cx);
        });
        cx.notify();
    }

    fn close_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = None;
        self.bridge.update(cx, |b, cx| {
            b.hide(cx);
            b.load(bridge::HOME_URL, cx);
        });
        cx.notify();
    }

    // ---- data ------------------------------------------------------------

    fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home = Load::Loading;
        let request = self.request(api::home_request(), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.home = match result {
                    Ok(value) => {
                        let shelves = api::parse_home(&value);
                        log::info!("home: {} shelves, {} items", shelves.len(), shelves.iter().map(|s| s.items.len()).sum::<usize>());
                        Load::Ready(shelves)
                    }
                    Err(err) => {
                        log::warn!("home failed: {err:#}");
                        Load::Failed(err.to_string())
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_explore(&mut self, cx: &mut Context<Self>) {
        self.explore = Load::Loading;
        let request = self.request(api::explore_request(), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.explore = match result {
                    Ok(value) => {
                        let shelves = api::parse_home(&value);
                        log::info!("explore: {:?}", shelves.iter().map(|s| format!("{} ({})", s.title, s.items.len())).collect::<Vec<_>>());
                        Load::Ready(shelves)
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Keeps the virtual list's row count in step with the open page.
    fn sync_collection_list(&self) {
        let count = match &self.collection {
            Load::Ready(page) => 1 + page.tracks.len() + page.shelves.len(),
            _ => 0,
        };
        if count != self.collection_list.item_count() {
            if count < self.collection_list.item_count() || self.collection_list.item_count() == 0 {
                self.collection_list.reset(count);
            } else {
                let old = self.collection_list.item_count();
                // Rows were added before the carousels: re-measure from the first new song on.
                let first_new = match &self.collection {
                    Load::Ready(page) => (1 + page.tracks.len()).saturating_sub(count - old).min(old),
                    _ => old,
                };
                self.collection_list.splice(first_new..old, count - first_new);
            }
        }
    }

    fn load_library(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in {
            self.library = Load::Idle;
            return;
        }
        self.library = Load::Loading;
        let request = self.request(api::library_playlists_request(), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.library = match result {
                    Ok(value) => {
                        let list = api::parse_library_playlists(&value);
                        log::info!("library: {} playlists", list.len());
                        Load::Ready(Rc::new(list))
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn navigate(&mut self, route: Route, cx: &mut Context<Self>) {
        if route == self.route {
            return;
        }
        let previous = std::mem::replace(&mut self.route, route.clone());
        self.back_stack.push(previous);
        self.show_suggestions = false;
        self.open_route(route, cx);
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.back_stack.pop() {
            self.route = route.clone();
            self.open_route(route, cx);
        }
    }

    fn open_route(&mut self, route: Route, cx: &mut Context<Self>) {
        match route {
            Route::Search(query) => self.run_search(query, cx),
            Route::Collection(collection) => self.load_collection(collection, cx),
            Route::Library => self.load_library(cx),
            Route::Settings => {}
            Route::Explore => {
                if !matches!(self.explore, Load::Ready(_)) {
                    self.load_explore(cx);
                }
            }
            Route::Home => {}
        }
        cx.notify();
    }

    fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.search = Load::Loading;
        let songs = self.request(api::search_songs_request(&query), cx);
        let everything = self.request(api::search_request(&query), cx);
        self._search_task = cx.spawn(async move |this, cx| {
            let (songs, everything) = futures::join!(songs, everything);
            let result = songs.and_then(|songs| Ok(api::parse_search(&songs, &everything?)));
            this.update(cx, |this, cx| {
                this.search = match result {
                    Ok(results) => {
                        log::info!("search: {} songs, {} collections", results.tracks.len(), results.collections.len());
                        let own_page = match std::env::var("YTM_SELFTEST_KIND").as_deref() {
                            Ok("liked") => Some(liked_songs()),
                            Ok("history") => Some(history()),
                            _ => None,
                        };
                        if this.selftest.is_some() {
                            for t in results.tracks.iter().take(3) {
                                log::info!("  song {} | {} | {:?} | {:?}", t.title, t.artists, t.album, t.duration);
                            }
                            for c in results.collections.iter().take(3) {
                                log::info!("  collection {} | {} | {:?}", c.title, c.subtitle, c.kind);
                            }
                            // Signed in, every played song lands in the account's history.
                            let play = std::env::var_os("YTM_SELFTEST_NOPLAY").is_none();
                            if let Some(first) = results.tracks.first().cloned().filter(|_| play) {
                                this.play_radio(first, cx);
                            }
                            let wanted = match std::env::var("YTM_SELFTEST_KIND").as_deref() {
                                Ok("playlist") => CollectionKind::Playlist,
                                Ok("artist") => CollectionKind::Artist,
                                _ => CollectionKind::Album,
                            };
                            if let Some(page) = own_page {
                                this.load_collection(page, cx);
                            } else if let Some(c) = results.collections.iter().find(|c| c.kind == wanted).cloned() {
                                this.load_collection(c, cx);
                            }
                        }
                        Load::Ready(Rc::new(results))
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        });
    }

    fn load_collection(&mut self, collection: Collection, cx: &mut Context<Self>) {
        self.collection = Load::Loading;
        let request = self.request(api::browse_request(&collection.browse_id), cx);
        self._collection_task = cx.spawn(async move |this, cx| {
            let result = request.await;
            let mut continuation = None;
            this.update(cx, |this, cx| {
                this.collection = match result {
                    Ok(value) => {
                        let mut page = api::parse_collection(&value);
                        if collection.browse_id == api::HISTORY_ID {
                            page.tracks = api::parse_all_tracks(&value);
                            page.continuation = None;
                            page.shelves.clear();
                        }
                        if page.title.is_empty() {
                            page.title = collection.title.clone();
                        }
                        if page.thumbnail.is_none() {
                            page.thumbnail = collection.thumbnail.clone();
                        }
                        if page.subtitle.is_empty() {
                            page.subtitle = collection.subtitle.clone();
                        }
                        log::info!(
                            "collection '{}': {} tracks, subtitle '{}', shelves {:?}",
                            page.title,
                            page.tracks.len(),
                            page.subtitle,
                            page.shelves.iter().map(|s| format!("{} ({})", s.title, s.items.len())).collect::<Vec<_>>()
                        );
                        continuation = page.continuation.take();
                        Load::Ready(Rc::new(page))
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                // A new page starts at the top with fresh row measurements.
                this.collection_list.reset(0);
                this.sync_collection_list();
                cx.notify();
            })
            .ok();

            // Fetch the remaining pages one after another; the list grows while it is shown.
            let mut pages = 0;
            while let Some(token) = continuation.take() {
                pages += 1;
                if pages > 100 {
                    break;
                }
                let Ok(request) = this.update(cx, |this, cx| { let (endpoint, body) = api::continuation_request(&token); this.request((&endpoint, body), cx) }) else {
                    return;
                };
                let value = match request.await {
                    Ok(value) => value,
                    Err(err) => {
                        log::warn!("loading more songs failed: {err:#}");
                        break;
                    }
                };
                let (more, next) = api::parse_continuation(&value);
                if more.is_empty() {
                    break;
                }
                continuation = next;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let Load::Ready(page) = &this.collection else { return false };
                        let mut page = (**page).clone();
                        for mut track in more {
                            if track.thumbnail.is_none() {
                                track.thumbnail = page.thumbnail.clone();
                            }
                            page.tracks.push(track);
                        }
                        log::info!("collection '{}': now {} tracks", page.title, page.tracks.len());
                        this.collection = Load::Ready(Rc::new(page));
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
    }

    fn on_search_input(&mut self, input: &Entity<InputState>, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                let query = input.read(cx).value().trim().to_string();
                if query.is_empty() {
                    self.suggestions.clear();
                    self._suggest_task = Task::ready(());
                    cx.notify();
                    return;
                }
                self.show_suggestions = true;
                self._suggest_task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                    let Ok(request) = this.update(cx, |this, cx| this.request(api::suggestions_request(&query), cx)) else {
                        return;
                    };
                    let Ok(value) = request.await else { return };
                    this.update(cx, |this, cx| {
                        this.suggestions = api::parse_suggestions(&value);
                        cx.notify();
                    })
                    .ok();
                });
            }
            InputEvent::PressEnter { .. } => {
                let query = input.read(cx).value().trim().to_string();
                if !query.is_empty() {
                    window.focus(&self.focus_handle, cx);
                    self.navigate(Route::Search(query), cx);
                }
            }
            InputEvent::Focus => {
                self.show_suggestions = true;
                cx.notify();
            }
            InputEvent::Blur => {}
        }
    }

    fn pick_suggestion(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |state, cx| state.set_value(text.clone(), window, cx));
        self.suggestions.clear();
        self.show_suggestions = false;
        window.focus(&self.focus_handle, cx);
        self.navigate(Route::Search(text), cx);
    }

    // ---- playback --------------------------------------------------------

    fn current(&self) -> Option<&Track> {
        self.queue.get(self.queue_index?)
    }

    fn play_list(&mut self, tracks: Rc<Vec<Track>>, index: usize, playlist_id: Option<String>, cx: &mut Context<Self>) {
        self.queue = tracks;
        self.queue_index = Some(index);
        self.queue_source = QueueSource::List { playlist_id };
        self.unshuffled = None;
        if self.settings.shuffle {
            self.shuffle_queue();
        }
        self.play_current(cx);
    }

    fn play_radio(&mut self, track: Track, cx: &mut Context<Self>) {
        self.queue = Rc::new(vec![track]);
        self.queue_index = Some(0);
        self.queue_source = QueueSource::Radio;
        self.unshuffled = None;
        self.play_current(cx);
    }

    /// Keeps the current song first and puts the rest of the queue in random order.
    fn shuffle_queue(&mut self) {
        let Some(index) = self.queue_index else { return };
        let mut rest: Vec<Track> = self
            .queue
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != index)
            .map(|(_, t)| t.clone())
            .collect();
        fastrand::shuffle(&mut rest);
        let mut queue = vec![self.queue[index].clone()];
        queue.extend(rest);
        self.unshuffled = Some(std::mem::replace(&mut self.queue, Rc::new(queue)));
        self.queue_index = Some(0);
    }

    fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        self.settings.shuffle = !self.settings.shuffle;
        self.settings.save();
        if self.settings.shuffle {
            self.shuffle_queue();
        } else if let Some(original) = self.unshuffled.take() {
            let current = self.current().map(|t| t.video_id.clone());
            self.queue_index = current
                .and_then(|id| original.iter().position(|t| t.video_id == id))
                .or(self.queue_index);
            self.queue = original;
        }
        cx.notify();
    }

    fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        self.settings.repeat = self.settings.repeat.next();
        self.settings.save();
        cx.notify();
    }

    fn on_media_command(&mut self, command: MediaCommand, cx: &mut Context<Self>) {
        match command {
            MediaCommand::Toggle => self.toggle(cx),
            MediaCommand::Play if self.player.paused => self.toggle(cx),
            MediaCommand::Pause if !self.player.paused => self.toggle(cx),
            MediaCommand::Play | MediaCommand::Pause => {}
            MediaCommand::Next => self.next(cx),
            MediaCommand::Previous => self.previous(cx),
            MediaCommand::SeekTo(seconds) => self.bridge.update(cx, |b, cx| b.seek(seconds, cx)),
        }
    }

    /// Tells the OS media overlay about the song and whether it plays, without flooding it.
    fn report_to_system(&mut self, _cx: &mut Context<Self>) {
        let Some(track) = self.current().cloned() else { return };
        let Some(media) = self.system_media.as_mut() else { return };
        if self.player.ad {
            return;
        }
        let duration_known = self.player.duration > 0.;
        let needs_metadata = match &self.media_metadata {
            Some((id, had_duration)) => *id != track.video_id || (!had_duration && duration_known),
            None => true,
        };
        if needs_metadata {
            media.set_track(&track, self.player.duration);
            self.media_metadata = Some((track.video_id.clone(), duration_known));
        }
        // Position updates every 10 s are enough for the overlay's progress bar.
        let report = (track.video_id, !self.player.paused, (self.player.time / 10.) as i64);
        if self.media_reported.as_ref() != Some(&report) {
            media.set_playing(report.1, self.player.time);
            self.media_reported = Some(report);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let typing = self.search_input.read(cx).focus_handle(cx).is_focused(window);
        let ctrl = keystroke.modifiers.control || keystroke.modifiers.platform;
        match keystroke.key.as_str() {
            "space" if !typing && !keystroke.modifiers.modified() => self.toggle(cx),
            "right" if ctrl && !typing => self.next(cx),
            "left" if ctrl && !typing => self.previous(cx),
            "k" | "f" | "l" if ctrl => {
                self.search_input.update(cx, |state, cx| state.focus(window, cx));
                self.show_suggestions = true;
            }
            "escape" if typing => {
                window.focus(&self.focus_handle, cx);
                self.show_suggestions = false;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn play_current(&mut self, cx: &mut Context<Self>) {
        self.start_current(true, cx);
    }

    /// Takes on a song the page already plays: everything `play_current` does but loading it.
    fn adopt_current(&mut self, cx: &mut Context<Self>) {
        self.start_current(false, cx);
    }

    fn start_current(&mut self, load: bool, cx: &mut Context<Self>) {
        let Some(track) = self.current().cloned() else { return };
        let playlist_id = match &self.queue_source {
            QueueSource::List { playlist_id } => playlist_id.clone(),
            QueueSource::Radio => None,
        };
        self.like = None;
        self.lyrics = Load::Loading;
        self.save_session();
        if load {
            self.player.time = 0.;
            self.play_requested = Some((track.video_id.clone(), std::time::Instant::now()));
            self.bridge.update(cx, |b, cx| b.play(&track.video_id, playlist_id.as_deref(), cx));
        }

        // The up-next answer carries the like status and, for single songs, the radio.
        let request = self.request(api::next_request(&track.video_id, playlist_id.as_deref()), cx);
        cx.spawn(async move |this, cx| {
            let Ok(value) = request.await else { return };
            let next = api::parse_next(&value);
            this.update(cx, |this, cx| {
                if this.current().map(|t| &t.video_id) != Some(&track.video_id) {
                    return;
                }
                log::info!(
                    "up next: {} tracks, like status {:?}, lyrics {:?}",
                    next.tracks.len(),
                    next.like_status,
                    next.lyrics_browse_id
                );
                this.like = next.like_status;
                this.load_lyrics(track.video_id.clone(), next.lyrics_browse_id.clone(), cx);
                if this.queue_source == QueueSource::Radio && this.queue.len() <= 1 {
                    let mut queue = vec![track.clone()];
                    queue.extend(next.tracks.into_iter().filter(|t| t.video_id != track.video_id));
                    this.queue = Rc::new(queue);
                    this.queue_index = Some(0);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Signed in, the page moves on to the next song by itself, gaplessly and without an
    /// "ended" event. Follow it when it matches the queue, otherwise put the queue's song back.
    fn follow_page(&mut self, cx: &mut Context<Self>) {
        if self.player.ad || self.resume_at.is_some() {
            return;
        }
        let Some(page_id) = self.player.video_id.clone() else { return };
        let (Some(index), Some(current)) = (self.queue_index, self.current().map(|t| t.video_id.clone())) else {
            return;
        };
        if page_id == current {
            self.play_requested = None;
            return;
        }
        // The app's own request may still be on its way.
        if self
            .play_requested
            .as_ref()
            .is_some_and(|(id, at)| *id == current && at.elapsed() < Duration::from_secs(8))
        {
            return;
        }
        if self.settings.repeat == Repeat::One {
            self.play_current(cx);
            return;
        }
        if let Some(position) = self.queue.iter().position(|t| t.video_id == page_id) {
            log::info!("the page moved on to queue entry {position}; following");
            self.queue_index = Some(position);
            self.adopt_current(cx);
            return;
        }
        if index + 1 < self.queue.len() {
            log::info!("the page started {page_id}, which is not next in the queue; playing the queue's song");
            self.queue_index = Some(index + 1);
            self.play_current(cx);
            return;
        }
        if self.settings.repeat == Repeat::All {
            self.queue_index = Some(0);
            self.play_current(cx);
            return;
        }
        // The queue is over and YouTube Music's autoplay goes on: keep that song in the queue.
        if self.adopting.as_deref() == Some(page_id.as_str()) {
            return;
        }
        self.adopting = Some(page_id.clone());
        let request = self.request(api::next_request(&page_id, None), cx);
        cx.spawn(async move |this, cx| {
            let found = request
                .await
                .ok()
                .and_then(|value| api::parse_next(&value).tracks.into_iter().find(|t| t.video_id == page_id));
            this.update(cx, |this, cx| {
                this.adopting = None;
                let Some(track) = found else { return };
                if this.player.video_id.as_deref() != Some(track.video_id.as_str()) {
                    return;
                }
                log::info!("autoplay continues with {}", track.title);
                let mut queue = (*this.queue).clone();
                queue.push(track);
                this.queue_index = Some(queue.len() - 1);
                this.queue = Rc::new(queue);
                this.adopt_current(cx);
            })
            .ok();
        })
        .detach();
    }

    fn load_lyrics(&mut self, video_id: String, browse_id: Option<String>, cx: &mut Context<Self>) {
        let Some(browse_id) = browse_id else {
            self.lyrics = Load::Ready(None);
            return;
        };
        let request = self.request(api::browse_request(&browse_id), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.current().map(|t| t.video_id.as_str()) != Some(video_id.as_str()) {
                    return;
                }
                this.lyrics = match result {
                    Ok(value) => {
                        let lyrics = api::parse_lyrics(&value);
                        log::info!(
                            "lyrics: {}",
                            lyrics.as_ref().map_or("none".to_string(), |l| format!("{} lines, {}", l.text.lines().count(), l.source))
                        );
                        Load::Ready(lyrics)
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        self.side_panel = if self.side_panel == Some(panel) { None } else { Some(panel) };
        cx.notify();
    }

    fn start_new_playlist(&mut self, track: Option<Track>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.signed_in {
            self.show_notice("Zum Anlegen von Playlists bitte anmelden", cx);
            return;
        }
        self.creating_playlist = Some(track);
        self.new_playlist_input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn create_playlist(&mut self, title: String, cx: &mut Context<Self>) {
        let track = self.creating_playlist.take().flatten();
        let request = self.request(api::create_playlist_request(&title, track.as_ref().map(|t| t.video_id.as_str())), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result.map(|value| api::parse_created_playlist(&value)) {
                    Ok(Some(_)) => {
                        this.show_notice(format!("Playlist „{title}“ angelegt"), cx);
                        this.load_library(cx);
                    }
                    Ok(None) => this.show_notice("YouTube Music hat keine Playlist angelegt", cx),
                    Err(err) => this.show_notice(format!("Anlegen fehlgeschlagen: {err}"), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Checks GitHub now and then every six hours.
    fn watch_for_updates(&mut self, cx: &mut Context<Self>) {
        let client = cx.http_client();
        self._update_task = cx.spawn(async move |this, cx| loop {
            match updater::check(client.clone()).await {
                Ok(Some(release)) => {
                    log::info!("update available: {}", release.version);
                    let still_open = this
                        .update(cx, |this, cx| {
                            if matches!(this.update, UpdateState::Idle | UpdateState::Failed(_)) {
                                this.update = UpdateState::Available(release);
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !still_open {
                        break;
                    }
                }
                Ok(None) => log::info!("no update; this is {}", updater::current_version()),
                Err(err) => log::warn!("update check failed: {err:#}"),
            }
            cx.background_executor().timer(Duration::from_secs(6 * 60 * 60)).await;
        });
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Available(release) = std::mem::replace(&mut self.update, UpdateState::Idle) else { return };
        self.update = UpdateState::Installing(release.clone());
        let client = cx.http_client();
        let install = cx.background_executor().spawn(updater::install(client, release.clone()));
        cx.spawn(async move |this, cx| {
            let result = install.await;
            this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(()) => {
                        log::info!("installed {}", release.version);
                        UpdateState::Ready(release)
                    }
                    Err(err) => {
                        log::warn!("update failed: {err:#}");
                        UpdateState::Failed(format!("{err:#}"))
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn restart_after_update(&mut self, cx: &mut Context<Self>) {
        match updater::restart() {
            Ok(()) => cx.quit(),
            Err(err) => self.show_notice(format!("Neustart fehlgeschlagen: {err}"), cx),
        }
    }

    fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, action): (String, Option<AnyElement>) = match &self.update {
            UpdateState::Idle => return None,
            UpdateState::Available(release) => (
                format!("v{} ist da", release.version),
                Some(
                    Button::new("install-update")
                        .xsmall()
                        .primary()
                        .label("Installieren")
                        .on_click(cx.listener(|this, _, _, cx| this.install_update(cx)))
                        .into_any_element(),
                ),
            ),
            UpdateState::Installing(release) => (
                format!("v{} wird geladen …", release.version),
                Some(Spinner::new().xsmall().into_any_element()),
            ),
            UpdateState::Ready(release) => (
                format!("v{} ist installiert", release.version),
                Some(
                    Button::new("restart-update")
                        .xsmall()
                        .primary()
                        .label("Neu starten")
                        .on_click(cx.listener(|this, _, _, cx| this.restart_after_update(cx)))
                        .into_any_element(),
                ),
            ),
            UpdateState::Failed(_) => ("Update fehlgeschlagen".into(), None),
        };
        let tooltip = match &self.update {
            UpdateState::Failed(err) => Some(err.clone()),
            _ => None,
        };
        let page_url = match &self.update {
            UpdateState::Available(r) | UpdateState::Installing(r) | UpdateState::Ready(r) => Some(r.page_url.clone()),
            _ => None,
        };
        Some(
            div()
                .mx_2()
                .mb_2()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(p::raised())
                .border_1()
                .border_color(p::border())
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(div().font_family(p::MONO).text_xs().text_color(p::accent()).child("// update"))
                        .child(
                            div()
                                .id("update-notes")
                                .text_xs()
                                .truncate()
                                .text_color(p::text())
                                .when(page_url.is_some(), |d| d.cursor_pointer().hover(|d| d.underline()))
                                .child(text)
                                .on_click(move |_, _, cx| {
                                    if let Some(url) = &page_url {
                                        cx.open_url(url);
                                    }
                                }),
                        )
                        .children(tooltip.map(|err| div().text_xs().truncate().text_color(p::faint()).child(err))),
                )
                .children(action)
                .into_any_element(),
        )
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.current().is_none() {
            return;
        }
        if !self.song_loaded() && self.player.video_id.is_none() {
            // A song restored from the last session: load it now and continue where it was.
            self.play_current(cx);
            return;
        }
        self.player.paused = !self.player.paused;
        self.bridge.update(cx, |b, cx| b.toggle(cx));
        cx.notify();
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.queue_index else { return };
        if index + 1 < self.queue.len() {
            self.queue_index = Some(index + 1);
            self.play_current(cx);
        } else if self.settings.repeat == Repeat::All && !self.queue.is_empty() {
            self.queue_index = Some(0);
            self.play_current(cx);
        }
    }

    fn previous(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.queue_index else { return };
        if self.player.time > 3. || index == 0 {
            self.bridge.update(cx, |b, cx| b.seek(0., cx));
        } else {
            self.queue_index = Some(index - 1);
            self.play_current(cx);
        }
    }

    fn play_queue_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.queue.len() {
            self.queue_index = Some(index);
            self.play_current(cx);
        }
    }

    fn remove_from_queue(&mut self, index: usize, cx: &mut Context<Self>) {
        if Some(index) == self.queue_index || index >= self.queue.len() {
            return;
        }
        let mut queue = (*self.queue).clone();
        queue.remove(index);
        if let Some(current) = self.queue_index.filter(|current| *current > index) {
            self.queue_index = Some(current - 1);
        }
        self.queue = Rc::new(queue);
        self.unshuffled = None;
        cx.notify();
    }

    /// Drops everything after the current song.
    fn clear_upcoming(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.queue_index else { return };
        let mut queue = (*self.queue).clone();
        queue.truncate(index + 1);
        self.queue = Rc::new(queue);
        self.unshuffled = None;
        cx.notify();
    }

    fn add_to_queue(&mut self, track: Track, cx: &mut Context<Self>) {
        let mut queue = (*self.queue).clone();
        let at = self.queue_index.map_or(queue.len(), |i| i + 1);
        queue.insert(at.min(queue.len()), track);
        let was_empty = self.queue_index.is_none();
        self.queue = Rc::new(queue);
        if was_empty {
            self.queue_index = Some(0);
            self.queue_source = QueueSource::List { playlist_id: None };
            self.play_current(cx);
        }
        self.show_notice("Als Nächstes eingereiht", cx);
    }

    fn toggle_like(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.current().cloned() else { return };
        if !self.signed_in {
            self.show_notice("Zum Liken bitte anmelden", cx);
            return;
        }
        let like = self.like != Some(LikeStatus::Like);
        self.like = Some(if like { LikeStatus::Like } else { LikeStatus::Indifferent });
        let request = self.request(api::like_request(&track.video_id, like), cx);
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| this.show_notice(format!("Like fehlgeschlagen: {err}"), cx)).ok();
            }
        })
        .detach();
        cx.notify();
    }

    fn add_to_playlist(&mut self, playlist: Collection, track: Track, cx: &mut Context<Self>) {
        let Some(playlist_id) = playlist.playlist_id().map(str::to_string) else { return };
        let request = self.request(api::add_to_playlist_request(&playlist_id, &track.video_id), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.show_notice(format!("Zu „{}“ hinzugefügt", playlist.title), cx),
                Err(err) => this.show_notice(format!("Hinzufügen fehlgeschlagen: {err}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn remove_from_playlist(&mut self, playlist_id: String, track: Track, cx: &mut Context<Self>) {
        let Some(request) = api::remove_from_playlist_request(&playlist_id, &track) else { return };
        let request = self.request(request, cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    if let Load::Ready(page) = &this.collection {
                        let mut page = (**page).clone();
                        page.tracks.retain(|t| t.set_video_id != track.set_video_id);
                        this.collection = Load::Ready(Rc::new(page));
                    }
                    this.show_notice("Aus der Playlist entfernt", cx);
                }
                Err(err) => this.show_notice(format!("Entfernen fehlgeschlagen: {err}"), cx),
            })
            .ok();
        })
        .detach();
    }

    // ---- rendering -------------------------------------------------------

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let nav = |id: &'static str, icon: Lucide, label: &'static str, route: Route, active: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2p5()
                .px_2p5()
                .py_1p5()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p::text() } else { p::muted() })
                .when(active, |d| d.bg(p::active()))
                .hover(|d| d.bg(p::hover()).text_color(p::text()))
                .child(Icon::new(icon).size_4())
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.navigate(route.clone(), cx)))
        };

        let playlists: Vec<AnyElement> = match &self.library {
            Load::Ready(list) => list
                .iter()
                .enumerate()
                .map(|(ix, playlist)| {
                    let active = matches!(&self.route, Route::Collection(c) if c.browse_id == playlist.browse_id);
                    let playlist = playlist.clone();
                    div()
                        .id(("sidebar-playlist", ix))
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .text_sm()
                        .truncate()
                        .cursor_pointer()
                        .text_color(if active { p::text() } else { p::muted() })
                        .when(active, |d| d.bg(p::active()))
                        .hover(|d| d.bg(p::hover()).text_color(p::text()))
                        .child(playlist.title.clone())
                        .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(playlist.clone()), cx)))
                        .into_any_element()
                })
                .collect(),
            Load::Loading => vec![div().px_2p5().child(Spinner::new().small()).into_any_element()],
            _ => Vec::new(),
        };

        div()
            .flex()
            .flex_col()
            .w(px(232.))
            .h_full()
            .flex_none()
            .bg(p::panel())
            .border_r_1()
            .border_color(p::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .h(px(52.))
                    .child(div().size(px(9.)).rounded_full().bg(p::accent()))
                    .child(div().font_family(p::MONO).text_sm().text_color(p::text()).child("ytm"))
                    .child(div().font_family(p::MONO).text_xs().text_color(p::faint()).child("v2 alpha")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_2()
                    .child(nav("nav-home", Lucide::House, "Start", Route::Home, self.route == Route::Home, cx))
                    .child(nav("nav-explore", Lucide::Compass, "Entdecken", Route::Explore, self.route == Route::Explore, cx))
                    .child(nav(
                        "nav-library",
                        Lucide::Library,
                        "Bibliothek",
                        Route::Library,
                        self.route == Route::Library,
                        cx,
                    ))
                    .when(self.signed_in, |d| {
                        let liked = Route::Collection(liked_songs());
                        let recent = Route::Collection(history());
                        let liked_active = self.route == liked;
                        let recent_active = self.route == recent;
                        d.child(nav("nav-liked", Lucide::Heart, "Lieblingssongs", liked, liked_active, cx))
                            .child(nav("nav-history", Lucide::Clock, "Verlauf", recent, recent_active, cx))
                    }),
            )
            .child(
                div()
                    .mt_5()
                    .mb_1()
                    .pl_4()
                    .pr_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().font_family(p::MONO).text_xs().text_color(p::faint()).child("// playlists"))
                    .when(self.signed_in, |d| {
                        d.child(
                            Button::new("new-playlist")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Plus)
                                .tooltip("Neue Playlist")
                                .on_click(cx.listener(|this, _, window, cx| this.start_new_playlist(None, window, cx))),
                        )
                    }),
            )
            .when(self.creating_playlist.is_some(), |d| {
                d.child(div().px_2().pb_1().child(Input::new(&self.new_playlist_input).xsmall()))
            })
            .child(
                div()
                    .id("sidebar-playlists")
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .children(playlists)
                    .when(!self.signed_in && self.page_ready, |d| {
                        d.child(
                            div()
                                .px_2p5()
                                .text_xs()
                                .text_color(p::faint())
                                .child("Melde dich an, um deine Playlists zu sehen."),
                        )
                    }),
            )
            .children(self.render_update_banner(cx))
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(p::border())
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(if self.signed_in {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(p::muted())
                            .child(div().size(px(6.)).rounded_full().bg(rgb(0x4ade80)))
                            .child("Verbunden")
                            .into_any_element()
                    } else {
                        Button::new("sign-in")
                            .w_full()
                            .small()
                            .primary()
                            .icon(Icon::new(Lucide::LogIn))
                            .label("Bei Google anmelden")
                            .disabled(!self.page_ready)
                            .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
                            .into_any_element()
                    }))
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .small()
                            .icon(IconName::Settings)
                            .tooltip("Einstellungen")
                            .when(self.route == Route::Settings, |b| b.selected(true))
                            .on_click(cx.listener(|this, _, _, cx| this.navigate(Route::Settings, cx))),
                    ),
            )
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let suggestions = (self.show_suggestions && !self.suggestions.is_empty()).then(|| {
            div()
                .id("suggestions")
                .absolute()
                .top(px(40.))
                .left_0()
                .w_full()
                .py_1()
                .bg(p::raised())
                .border_1()
                .border_color(p::border())
                .rounded_lg()
                .shadow_lg()
                .children(self.suggestions.iter().enumerate().map(|(ix, text)| {
                    let value = text.clone();
                    div()
                        .id(("suggestion", ix))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .text_sm()
                        .text_color(p::text())
                        .cursor_pointer()
                        .hover(|d| d.bg(p::hover()))
                        .child(Icon::new(IconName::Search).size_3p5().text_color(p::faint()))
                        .child(text.clone())
                        .on_click(cx.listener(move |this, _, window, cx| this.pick_suggestion(value.clone(), window, cx)))
                }))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.show_suggestions = false;
                    cx.notify();
                }))
        });

        div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(52.))
            .px_4()
            .flex_none()
            .border_b_1()
            .border_color(p::border())
            .child(
                Button::new("back")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .disabled(self.back_stack.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.go_back(cx))),
            )
            .child(
                div()
                    .relative()
                    .w(px(440.))
                    .child(Input::new(&self.search_input).small().prefix(Icon::new(IconName::Search).size_3p5()).cleanable(true))
                    .children(suggestions),
            )
    }

    fn render_content(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(overlay) = self.overlay {
            return self.render_overlay(overlay, cx).into_any_element();
        }
        if !self.page_ready {
            return centered(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(Spinner::new())
                    .child(div().text_sm().text_color(p::muted()).child("Verbinde mit YouTube Music …")),
            );
        }
        if let (Route::Collection(_), Load::Ready(_)) = (&self.route, &self.collection) {
            return self.render_collection_list(cx);
        }
        let body = match &self.route {
            Route::Home => self.render_home(cx),
            Route::Explore => self.render_explore(cx),
            Route::Search(query) => self.render_search(query, cx),
            Route::Library => self.render_library(cx),
            Route::Settings => self.render_settings(cx),
            Route::Collection(_) => match &self.collection {
                Load::Failed(err) => error_view(err),
                _ => loading(),
            },
        };
        div()
            .id("content")
            .size_full()
            .overflow_y_scrollbar()
            .child(div().px_8().py_6().child(body))
            .into_any_element()
    }

    fn render_overlay(&self, overlay: Overlay, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = match overlay {
            Overlay::Login => "Melde dich mit deinem Google-Konto an. Danach geht es automatisch weiter.",
            Overlay::Consent => "YouTube braucht hier einmal deine Auswahl, danach lädt die Musik.",
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(p::border())
                    .child(div().text_sm().text_color(p::muted()).child(hint))
                    .when(overlay == Overlay::Login, |d| {
                        d.child(
                            Button::new("close-overlay")
                                .small()
                                .ghost()
                                .label("Abbrechen")
                                .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx))),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().child(self.bridge.read(cx).webview().clone()))
    }

    fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.home {
            Load::Ready(shelves) if shelves.is_empty() => empty("Hier ist noch nichts. Hör ein paar Songs, dann füllt sich die Startseite."),
            Load::Ready(shelves) => div()
                .flex()
                .flex_col()
                .gap_8()
                .child(heading(if self.signed_in { "Für dich" } else { "Entdecken" }))
                .children(shelves.iter().enumerate().map(|(ix, shelf)| self.render_shelf(ix, shelf, cx)))
                .into_any_element(),
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let row = |title: &'static str, hint: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_6()
                .py_3()
                .border_b_1()
                .border_color(p::border())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_sm().text_color(p::text()).child(title))
                        .child(div().text_xs().text_color(p::muted()).child(hint)),
                )
                .child(control)
        };
        let account = if self.signed_in {
            row(
                "Google-Konto",
                "Angemeldet. Likes, Playlists und Verlauf gehören zu diesem Konto.",
                Button::new("sign-out")
                    .small()
                    .ghost()
                    .icon(Icon::new(Lucide::LogOut))
                    .label("Abmelden")
                    .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx)))
                    .into_any_element(),
            )
        } else {
            row(
                "Google-Konto",
                "Nicht angemeldet. Ohne Konto gibt es Werbung und keine Bibliothek.",
                Button::new("settings-sign-in")
                    .small()
                    .primary()
                    .icon(Icon::new(Lucide::LogIn))
                    .label("Anmelden")
                    .disabled(!self.page_ready)
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
                    .into_any_element(),
            )
        };
        let discord = row(
            "Discord-Status",
            "Zeigt in Discord, welcher Song gerade läuft.",
            Switch::new("discord-switch")
                .checked(self.settings.discord)
                .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_discord(*checked, cx)))
                .into_any_element(),
        );
        let updates = row(
            "Automatisch nach Updates suchen",
            "Beim Start und alle sechs Stunden auf GitHub.",
            Switch::new("update-switch")
                .checked(self.settings.auto_update)
                .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_auto_update(*checked, cx)))
                .into_any_element(),
        );
        let check_now = row(
            "Version",
            env!("CARGO_PKG_VERSION"),
            Button::new("check-updates")
                .small()
                .ghost()
                .label("Jetzt prüfen")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.watch_for_updates(cx);
                    this.show_notice("Suche nach Updates …", cx);
                }))
                .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .max_w(px(640.))
            .gap_6()
            .child(heading("Einstellungen"))
            .child(div().flex().flex_col().child(section_label("konto")).child(account))
            .child(div().flex().flex_col().child(section_label("wiedergabe")).child(discord))
            .child(div().flex().flex_col().child(section_label("updates")).child(updates).child(check_now))
            .into_any_element()
    }

    fn render_explore(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.explore {
            Load::Ready(shelves) => div()
                .flex()
                .flex_col()
                .gap_8()
                .child(heading("Entdecken"))
                .children(shelves.iter().enumerate().map(|(ix, shelf)| self.render_shelf(500 + ix, shelf, cx)))
                .into_any_element(),
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    fn render_shelf(&self, shelf_ix: usize, shelf: &Shelf, cx: &mut Context<Self>) -> AnyElement {
        let tracks: Rc<Vec<Track>> = Rc::new(
            shelf
                .items
                .iter()
                .filter_map(|i| match i {
                    ShelfItem::Track(t) => Some(t.clone()),
                    _ => None,
                })
                .collect(),
        );
        let mut track_ix = 0;
        let tiles: Vec<AnyElement> = shelf
            .items
            .iter()
            .enumerate()
            .map(|(ix, item)| match item {
                ShelfItem::Track(track) => {
                    let index = track_ix;
                    track_ix += 1;
                    let tracks = tracks.clone();
                    tile(
                        ElementId::NamedInteger(format!("shelf-{shelf_ix}").into(), ix as u64),
                        track.thumbnail.clone(),
                        track.title.clone(),
                        track.artists.clone(),
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let track = tracks[index].clone();
                        if tracks.len() > 1 {
                            this.play_list(tracks.clone(), index, None, cx);
                        } else {
                            this.play_radio(track, cx);
                        }
                    }))
                    .into_any_element()
                }
                ShelfItem::Collection(collection) => {
                    let target = collection.clone();
                    tile(
                        ElementId::NamedInteger(format!("shelf-{shelf_ix}").into(), ix as u64),
                        collection.thumbnail.clone(),
                        collection.title.clone(),
                        collection.subtitle.clone(),
                        collection.kind == CollectionKind::Artist,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                    .into_any_element()
                }
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child(shelf.title.clone()))
            .child(
                div()
                    .id(ElementId::NamedInteger("shelf-scroll".into(), shelf_ix as u64))
                    .flex()
                    .gap_4()
                    .overflow_x_scroll()
                    .pb_2()
                    .children(tiles),
            )
            .into_any_element()
    }

    fn render_search(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        match &self.search {
            Load::Ready(results) => {
                let tracks = Rc::new(results.tracks.clone());
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(heading(format!("„{query}“")))
                    .when(!results.collections.is_empty(), |d| {
                        d.child(
                            div()
                                .id("search-collections")
                                .flex()
                                .gap_4()
                                .overflow_x_scroll()
                                .pb_2()
                                .children(results.collections.iter().enumerate().map(|(ix, c)| {
                                    let target = c.clone();
                                    tile(
                                        ElementId::NamedInteger("search-tile".into(), ix as u64),
                                        c.thumbnail.clone(),
                                        c.title.clone(),
                                        c.subtitle.clone(),
                                        c.kind == CollectionKind::Artist,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                                })),
                        )
                    })
                    .child(section_label("songs"))
                    .child(self.render_track_list(
                        &TrackList {
                            id: "search",
                            tracks,
                            playlist_id: None,
                            editable: false,
                        },
                        cx,
                    ))
                    .into_any_element()
            }
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    fn render_library(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.signed_in {
            return empty("Melde dich an, um deine Bibliothek zu sehen.");
        }
        match &self.library {
            Load::Ready(list) => div()
                .flex()
                .flex_col()
                .gap_6()
                .child(heading("Bibliothek"))
                .child(div().flex().flex_wrap().gap_5().children(list.iter().enumerate().map(|(ix, c)| {
                    let target = c.clone();
                    tile(
                        ElementId::NamedInteger("library-tile".into(), ix as u64),
                        c.thumbnail.clone(),
                        c.title.clone(),
                        c.subtitle.clone(),
                        false,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                })))
                .into_any_element(),
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    fn collection_track_list(&self, collection: &Collection, page: &CollectionPage) -> TrackList {
        let playlist_id = collection.playlist_id().map(str::to_string);
        TrackList {
            id: "collection",
            tracks: Rc::new(page.tracks.clone()),
            editable: playlist_id.is_some() && self.signed_in,
            playlist_id,
        }
    }

    /// The open album, playlist or artist as one virtual list.
    fn render_collection_list(&self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_collection_list();
        let this = cx.entity();
        div()
            .relative()
            .size_full()
            .child(
                list(self.collection_list.clone(), move |ix, window, cx| {
                    this.update(cx, |this, cx| this.render_collection_item(ix, window, cx))
                })
                .size_full(),
            )
            .child(Scrollbar::vertical(&self.collection_list))
            .into_any_element()
    }

    fn render_collection_item(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (Route::Collection(collection), Load::Ready(page)) = (&self.route, &self.collection) else {
            return div().into_any_element();
        };
        let (collection, page) = (collection.clone(), page.clone());
        let track_count = page.tracks.len();
        let body = if ix == 0 {
            self.render_collection_header(&collection, &page, cx)
        } else if ix <= track_count {
            let list = self.collection_track_list(&collection, &page);
            self.render_track_row(&list, ix - 1, cx)
        } else if let Some(shelf) = page.shelves.get(ix - 1 - track_count) {
            div().pt_8().child(self.render_shelf(1000 + ix, shelf, cx)).into_any_element()
        } else {
            div().into_any_element()
        };
        let last = ix + 1 == 1 + track_count + page.shelves.len();
        div().px_8().when(ix == 0, |d| d.pt_6()).when(last, |d| d.pb_8()).child(body).into_any_element()
    }

    fn render_collection_header(&self, collection: &Collection, page: &CollectionPage, cx: &mut Context<Self>) -> AnyElement {
        let list = self.collection_track_list(collection, page);
        let tracks = list.tracks.clone();
        let playlist_id = list.playlist_id.clone();
        let play_all = cx.listener(move |this, _, _, cx| {
            if !tracks.is_empty() {
                this.play_list(tracks.clone(), 0, playlist_id.clone(), cx);
            }
        });
        let shuffle_tracks = list.tracks.clone();
        let shuffle_playlist = list.playlist_id.clone();
        let shuffle_all = cx.listener(move |this, _, _, cx| {
            if shuffle_tracks.is_empty() {
                return;
            }
            if !this.settings.shuffle {
                this.toggle_shuffle(cx);
            }
            let start = fastrand::usize(..shuffle_tracks.len());
            this.play_list(shuffle_tracks.clone(), start, shuffle_playlist.clone(), cx);
        });
        let count = if page.tracks.is_empty() { String::new() } else { format!("{} songs", page.tracks.len()) };
        div()
            .flex()
            .items_end()
            .gap_6()
            .pb_6()
            .child(cover(page.thumbnail.clone(), 168., collection.kind == CollectionKind::Artist))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .min_w_0()
                    .child(section_label(match collection.kind {
                        CollectionKind::Album => "album",
                        CollectionKind::Artist => "artist",
                        CollectionKind::Playlist => "playlist",
                        CollectionKind::Other => "liste",
                    }))
                    .child(div().text_3xl().font_weight(FontWeight::BOLD).text_color(p::text()).child(page.title.clone()))
                    .child(div().text_sm().text_color(p::muted()).child(page.subtitle.clone()))
                    .child(
                        div()
                            .mt_2()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("play-all")
                                    .primary()
                                    .small()
                                    .icon(IconName::Play)
                                    .label("Abspielen")
                                    .disabled(page.tracks.is_empty())
                                    .on_click(play_all),
                            )
                            .child(
                                Button::new("shuffle-all")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Shuffle))
                                    .label("Zufall")
                                    .disabled(page.tracks.is_empty())
                                    .on_click(shuffle_all),
                            )
                            .child(div().ml_2().font_family(p::MONO).text_xs().text_color(p::faint()).child(count)),
                    ),
            )
            .into_any_element()
    }

    fn render_track_list(&self, list: &TrackList, cx: &mut Context<Self>) -> AnyElement {
        if list.tracks.is_empty() {
            return empty("Keine Songs gefunden.");
        }
        div()
            .flex()
            .flex_col()
            .children((0..list.tracks.len()).map(|ix| self.render_track_row(list, ix, cx)))
            .into_any_element()
    }

    /// What a song's menu offers; shared by its "…" button and right-click.
    fn track_menu(&self, track: &Track, remove_from: Option<String>, cx: &mut Context<Self>) -> MenuBuilder {
        let this = cx.entity().downgrade();
        let playlists = match &self.library {
            Load::Ready(list) => list.clone(),
            _ => Rc::new(Vec::new()),
        };
        let signed_in = self.signed_in;
        let track = track.clone();
        Rc::new(move |menu, window, cx| {
            let item = |label: &'static str, action: Rc<dyn Fn(&mut YtmApp, &mut Window, &mut Context<YtmApp>)>| {
                let this = this.clone();
                PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let action = action.clone();
                    this.update(cx, |this, cx| action(this, window, cx)).ok();
                })
            };
            let t = track.clone();
            let mut menu = menu.item(item("Als Nächstes spielen", Rc::new(move |this, _, cx| this.add_to_queue(t.clone(), cx))));
            let t = track.clone();
            menu = menu.item(item("Song-Radio starten", Rc::new(move |this, _, cx| this.play_radio(t.clone(), cx))));
            if let Some(artist) = track.artist_page() {
                menu = menu.separator().item(item(
                    "Zum Künstler",
                    Rc::new(move |this, _, cx| this.navigate(Route::Collection(artist.clone()), cx)),
                ));
            }
            if let Some(album) = track.album_page() {
                menu = menu.item(item("Zum Album", Rc::new(move |this, _, cx| this.navigate(Route::Collection(album.clone()), cx))));
            }
            if signed_in {
                let playlists = playlists.clone();
                let this = this.clone();
                let track = track.clone();
                menu = menu.separator().submenu("Zu Playlist hinzufügen", window, cx, move |mut sub, _, _| {
                    let new_this = this.clone();
                    let new_track = track.clone();
                    sub = sub.item(PopupMenuItem::new("Neue Playlist …").on_click(move |_, window, cx| {
                        new_this.update(cx, |this, cx| this.start_new_playlist(Some(new_track.clone()), window, cx)).ok();
                    }));
                    if !playlists.is_empty() {
                        sub = sub.separator();
                    }
                    for playlist in playlists.iter() {
                        let this = this.clone();
                        let track = track.clone();
                        let playlist = playlist.clone();
                        sub = sub.item(PopupMenuItem::new(playlist.title.clone()).on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.add_to_playlist(playlist.clone(), track.clone(), cx)).ok();
                        }));
                    }
                    sub
                });
            }
            if let Some(playlist_id) = remove_from.clone().filter(|_| track.set_video_id.is_some()) {
                let t = track.clone();
                menu = menu.item(item(
                    "Aus dieser Playlist entfernen",
                    Rc::new(move |this, _, cx| this.remove_from_playlist(playlist_id.clone(), t.clone(), cx)),
                ));
            }
            menu
        })
    }

    fn render_track_row(&self, list: &TrackList, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(track) = list.tracks.get(ix) else { return div().into_any_element() };
        let is_current = self.current().map(|t| t.video_id.as_str()) == Some(track.video_id.as_str());
        let menu = self.track_menu(track, list.playlist_id.clone().filter(|_| list.editable), cx);
        let id = list.id;
        let tracks = list.tracks.clone();
        let source = list.playlist_id.clone();

        let artist_link = track.artist_page().map(|artist| {
            div()
                .id(ElementId::NamedInteger(format!("{id}-artist").into(), ix as u64))
                .text_xs()
                .truncate()
                .text_color(p::muted())
                .hover(|d| d.text_color(p::text()).underline())
                .child(track.artists.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.navigate(Route::Collection(artist.clone()), cx);
                }))
                .into_any_element()
        });
        let album_link = match track.album_page() {
            Some(album) => div()
                .id(ElementId::NamedInteger(format!("{id}-album").into(), ix as u64))
                .truncate()
                .hover(|d| d.text_color(p::text()).underline())
                .child(track.album.clone().unwrap_or_default())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.navigate(Route::Collection(album.clone()), cx);
                }))
                .into_any_element(),
            None => div().truncate().child(track.album.clone().unwrap_or_default()).into_any_element(),
        };

        div()
            .id(ElementId::NamedInteger(id.into(), ix as u64))
            .flex()
            .items_center()
            .gap_3()
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(p::hover()))
            .child(
                div()
                    .w(px(32.))
                    .flex_none()
                    .font_family(p::MONO)
                    .text_xs()
                    .text_color(if is_current { p::accent() } else { p::faint() })
                    .child(if is_current { "▶".to_string() } else { format!("{:02}", ix + 1) }),
            )
            .child(cover(track.thumbnail.clone(), 40., false))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .text_color(if is_current { p::accent() } else { p::text() })
                            .child(track.title.clone()),
                    )
                    .child(artist_link.unwrap_or_else(|| {
                        div().text_xs().truncate().text_color(p::muted()).child(track.artists.clone()).into_any_element()
                    })),
            )
            .child(div().w(px(220.)).flex_none().text_xs().text_color(p::faint()).child(album_link))
            .child(
                div()
                    .w(px(48.))
                    .flex_none()
                    .font_family(p::MONO)
                    .text_xs()
                    .text_color(p::faint())
                    .child(track.duration.clone().unwrap_or_default()),
            )
            .child(
                Button::new(ElementId::NamedInteger(format!("{id}-menu").into(), ix as u64))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .dropdown_menu({
                        let menu = menu.clone();
                        move |m, window, cx| menu(m, window, cx)
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if source.is_some() || tracks.len() > 1 {
                    this.play_list(tracks.clone(), ix, source.clone(), cx);
                } else {
                    this.play_radio(tracks[ix].clone(), cx);
                }
            }))
            .context_menu(move |m, window, cx| menu(m, window, cx))
            .into_any_element()
    }

    fn render_queue(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .w(px(300.))
            .h_full()
            .flex_none()
            .bg(p::panel())
            .border_l_1()
            .border_color(p::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(52.))
                    .pl_4()
                    .pr_2()
                    .child(
                        div()
                            .font_family(p::MONO)
                            .text_xs()
                            .text_color(p::faint())
                            .child(format!("// warteschlange · {}", self.queue.len())),
                    )
                    .child(
                        Button::new("clear-queue")
                            .ghost()
                            .xsmall()
                            .label("Leeren")
                            .tooltip("Alles nach dem aktuellen Song entfernen")
                            .disabled(self.queue_index.is_none_or(|i| i + 1 >= self.queue.len()))
                            .on_click(cx.listener(|this, _, _, cx| this.clear_upcoming(cx))),
                    ),
            )
            .child(
                div()
                    .id("queue-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .px_2()
                    .children(self.queue.iter().enumerate().map(|(ix, track)| {
                        let is_current = Some(ix) == self.queue_index;
                        div()
                            .id(("queue-item", ix))
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .p_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .when(is_current, |d| d.bg(p::active()))
                            .hover(|d| d.bg(p::hover()))
                            .group("queue-row")
                            .child(cover(track.thumbnail.clone(), 34., false))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(if is_current { p::accent() } else { p::text() })
                                            .child(track.title.clone()),
                                    )
                                    .child(div().text_xs().truncate().text_color(p::muted()).child(track.artists.clone())),
                            )
                            .when(!is_current, |d| {
                                d.child(
                                    div()
                                        .invisible()
                                        .group_hover("queue-row", |d| d.visible())
                                        .child(
                                            Button::new(("queue-remove", ix))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Close)
                                                .tooltip("Aus der Warteschlange")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_from_queue(ix, cx);
                                                })),
                                        ),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.play_queue_index(ix, cx)))
                    })),
            )
    }

    fn render_lyrics(&self) -> impl IntoElement {
        let body = match &self.lyrics {
            Load::Ready(Some(lyrics)) => div()
                .flex()
                .flex_col()
                .gap_4()
                .child(div().text_sm().line_height(rems(1.6)).text_color(p::text()).child(lyrics.text.clone()))
                .child(div().font_family(p::MONO).text_xs().text_color(p::faint()).child(lyrics.source.clone()))
                .into_any_element(),
            Load::Ready(None) => div()
                .text_sm()
                .text_color(p::muted())
                .child("Für diesen Song gibt es keinen Songtext.")
                .into_any_element(),
            Load::Failed(err) => div().text_xs().text_color(p::faint()).child(err.clone()).into_any_element(),
            _ => div().flex().justify_center().py_8().child(Spinner::new()).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .w(px(340.))
            .h_full()
            .flex_none()
            .bg(p::panel())
            .border_l_1()
            .border_color(p::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(52.))
                    .px_4()
                    .font_family(p::MONO)
                    .text_xs()
                    .text_color(p::faint())
                    .child("// songtext"),
            )
            .child(div().id("lyrics-scroll").flex_1().min_h_0().overflow_y_scrollbar().px_5().pb_6().child(body))
    }

    fn render_player_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let track = self.current().cloned();
        let has_track = track.is_some();
        let duration = self.player.duration;
        let shown_time = match self.seeking {
            Some(fraction) => fraction as f64 * duration,
            None => self.player.time,
        };
        let liked = self.like == Some(LikeStatus::Like);
        let volume_icon = match self.player.volume {
            0 => Lucide::VolumeX,
            1..=50 => Lucide::Volume1,
            _ => Lucide::Volume2,
        };

        div()
            .flex()
            .items_center()
            .h(px(76.))
            .flex_none()
            .px_4()
            .gap_4()
            .bg(p::panel())
            .border_t_1()
            .border_color(p::border())
            // now playing
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .w(px(300.))
                    .flex_none()
                    .min_w_0()
                    .children(track.as_ref().map(|t| cover(t.thumbnail.clone(), 48., false)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child({
                                let album = track.as_ref().and_then(Track::album_page);
                                div()
                                    .id("now-title")
                                    .text_sm()
                                    .truncate()
                                    .text_color(p::text())
                                    .when(album.is_some(), |d| d.cursor_pointer().hover(|d| d.underline()))
                                    .child(track.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| "Nichts läuft".into()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(album) = &album {
                                            this.navigate(Route::Collection(album.clone()), cx);
                                        }
                                    }))
                            })
                            .child(if self.player.ad {
                                div()
                                    .font_family(p::MONO)
                                    .text_xs()
                                    .text_color(p::accent())
                                    .child("werbung · der song startet gleich")
                                    .into_any_element()
                            } else {
                                let artist = track.as_ref().and_then(Track::artist_page);
                                div()
                                    .id("now-artist")
                                    .text_xs()
                                    .truncate()
                                    .text_color(p::muted())
                                    .when(artist.is_some(), |d| d.cursor_pointer().hover(|d| d.text_color(p::text()).underline()))
                                    .child(track.as_ref().map(|t| t.artists.clone()).unwrap_or_default())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(artist) = &artist {
                                            this.navigate(Route::Collection(artist.clone()), cx);
                                        }
                                    }))
                                    .into_any_element()
                            }),
                    )
                    .when(has_track, |d| {
                        d.child(
                            Button::new("like")
                                .ghost()
                                .small()
                                .icon(Icon::new(if liked { IconName::Heart } else { IconName::HeartOff }).when(liked, |i| i.text_color(p::accent())))
                                .tooltip(if liked { "Like entfernen" } else { "Liken" })
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_like(cx))),
                        )
                    }),
            )
            // transport
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .flex_1()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("shuffle")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Shuffle).when(self.settings.shuffle, |i| i.text_color(p::accent())))
                                    .tooltip(if self.settings.shuffle { "Zufallswiedergabe aus" } else { "Zufallswiedergabe an" })
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_shuffle(cx))),
                            )
                            .child(
                                Button::new("prev")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::SkipBack))
                                    .disabled(!has_track)
                                    .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                            )
                            .child(
                                div()
                                    .id("play-pause")
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(px(36.))
                                    .rounded_full()
                                    .bg(p::text())
                                    .text_color(p::bg())
                                    .cursor_pointer()
                                    .hover(|d| d.bg(p::accent()))
                                    .child(if self.player.buffering && !self.player.paused {
                                        Spinner::new().small().color(p::bg().into()).into_any_element()
                                    } else {
                                        Icon::new(if self.player.paused || !has_track { IconName::Play } else { IconName::Pause })
                                            .size_4()
                                            .into_any_element()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                            )
                            .child(
                                Button::new("next")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::SkipForward))
                                    .disabled(!has_track)
                                    .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                            )
                            .child(
                                Button::new("repeat")
                                    .ghost()
                                    .small()
                                    .icon(
                                        Icon::new(if self.settings.repeat == Repeat::One { Lucide::Repeat1 } else { Lucide::Repeat })
                                            .when(self.settings.repeat != Repeat::Off, |i| i.text_color(p::accent())),
                                    )
                                    .tooltip(match self.settings.repeat {
                                        Repeat::Off => "Wiederholen: aus",
                                        Repeat::All => "Wiederholen: alle",
                                        Repeat::One => "Wiederholen: dieser Song",
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| this.cycle_repeat(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .w_full()
                            .max_w(px(620.))
                            .child(time_label(shown_time))
                            .child(div().flex_1().child(Slider::new(&self.progress).disabled(!has_track || self.player.ad)))
                            .child(time_label(duration)),
                    ),
            )
            // volume + queue
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap_2()
                    .w(px(300.))
                    .flex_none()
                    .child(
                        Button::new("lyrics")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::MicVocal).when(self.side_panel == Some(SidePanel::Lyrics), |i| i.text_color(p::accent())))
                            .tooltip("Songtext")
                            .disabled(!has_track)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Lyrics, cx))),
                    )
                    .child(
                        Button::new("queue")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::ListMusic).when(self.side_panel == Some(SidePanel::Queue), |i| i.text_color(p::accent())))
                            .tooltip("Warteschlange")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Queue, cx))),
                    )
                    .child(Icon::new(volume_icon).size_4().text_color(p::muted()))
                    .child(div().w(px(110.)).child(Slider::new(&self.volume))),
            )
    }
}

impl Render for YtmApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
        FIRST_FRAME.call_once(|| log::info!("first frame rendered"));
        let panel = self.side_panel.filter(|_| self.overlay.is_none() && self.current().is_some());
        let focus_handle = self.focus_handle.clone();
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .size_full()
            .bg(p::bg())
            .text_color(p::text())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    // A click gives the keyboard back to the player first; a text field that is
                    // clicked takes it again in the bubble phase.
                    .capture_any_mouse_down(move |_, window, cx| window.focus(&focus_handle, cx))
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(self.render_top_bar(cx))
                            .child(div().flex_1().min_h_0().child(self.render_content(cx))),
                    )
                    .map(|d| match panel {
                        Some(SidePanel::Queue) => d.child(self.render_queue(cx)),
                        Some(SidePanel::Lyrics) => d.child(self.render_lyrics()),
                        None => d,
                    }),
            )
            .child(self.render_player_bar(cx))
            .when(self.overlay.is_none() && std::env::var_os("YTM_WEB_VISIBLE").is_some(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(16.))
                        .bottom(px(92.))
                        .w(px(360.))
                        .h(px(220.))
                        .child(self.bridge.read(cx).webview().clone()),
                )
            })
            .children(self.notice.clone().map(|notice| {
                div()
                    .absolute()
                    .bottom(px(92.))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .rounded_lg()
                            .bg(p::raised())
                            .border_1()
                            .border_color(p::border())
                            .text_sm()
                            .shadow_lg()
                            .child(notice),
                    )
            }))
    }
}

// ---- small building blocks ---------------------------------------------------

fn heading(text: impl Into<SharedString>) -> impl IntoElement {
    div().text_2xl().font_weight(FontWeight::BOLD).text_color(p::text()).child(text.into())
}

fn section_label(text: &'static str) -> impl IntoElement {
    div().font_family(p::MONO).text_xs().text_color(p::faint()).child(format!("// {text}"))
}

fn time_label(seconds: f64) -> impl IntoElement {
    div()
        .w(px(44.))
        .font_family(p::MONO)
        .text_xs()
        .text_color(p::faint())
        .flex()
        .justify_center()
        .child(api::format_time(seconds))
}

fn cover(url: Option<String>, size: f32, round: bool) -> AnyElement {
    let frame = div()
        .size(px(size))
        .flex_none()
        .overflow_hidden()
        .bg(p::raised())
        .map(|d| if round { d.rounded_full() } else { d.rounded(px((size / 10.).clamp(3., 8.))) });
    match url {
        Some(url) => frame.child(img(url).size_full().object_fit(ObjectFit::Cover)).into_any_element(),
        None => frame
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(Lucide::Music).size_4().text_color(p::faint()))
            .into_any_element(),
    }
}

fn tile(id: ElementId, thumbnail: Option<String>, title: String, subtitle: String, round: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .gap_2()
        .w(px(164.))
        .flex_none()
        .p_2()
        .rounded_lg()
        .cursor_pointer()
        .hover(|d| d.bg(p::hover()))
        .child(cover(thumbnail, 148., round))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(div().text_sm().truncate().text_color(p::text()).child(title))
                .child(div().text_xs().truncate().text_color(p::muted()).child(subtitle)),
        )
}

fn centered(child: impl IntoElement) -> AnyElement {
    div().size_full().flex().items_center().justify_center().child(child).into_any_element()
}

fn loading() -> AnyElement {
    div().py_16().flex().justify_center().child(Spinner::new()).into_any_element()
}

fn empty(text: &'static str) -> AnyElement {
    div().py_16().flex().justify_center().text_sm().text_color(p::muted()).child(text).into_any_element()
}

fn error_view(err: &str) -> AnyElement {
    div()
        .py_16()
        .flex()
        .flex_col()
        .items_center()
        .gap_2()
        .child(div().text_sm().text_color(p::text()).child("Das hat nicht geklappt."))
        .child(div().max_w(px(520.)).text_xs().text_color(p::faint()).child(err.to_string()))
        .into_any_element()
}
