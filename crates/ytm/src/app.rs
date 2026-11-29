//! The main window: sidebar, content, player bar, and the sign-in overlay.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{Theme, scroll::ScrollbarMode};
use gpui_kit::component::{
    Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    scroll::{ScrollableElement as _, Scrollbar},
    switch::Switch,
};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::component::Disableable as _;
use serde_json::Value;

use crate::api::{self, Collection, CollectionKind, CollectionPage, LikeStatus, Lyrics, SearchResults, Shelf, ShelfItem, Track};
use crate::bridge::{self, Bridge, BridgeEvent, PlayerState};
use crate::backdrop;
use crate::media::{MediaCommand, SystemMedia};
use crate::palette as p;
use crate::discord::{Discord, Presence};
use crate::download::{self, Downloader};
use crate::loader::logo_loader;
use crate::lyrics::{self, SyncedLine};
use crate::smooth_scroll::smooth_scroll;
use crate::taskbar::{Taskbar, TaskbarEvent};
use crate::settings::{PlaylistFolder, Repeat, SavedWindow, Session, Settings, SidebarSize};
use crate::updater::{self, Progress, Release};
use futures::StreamExt as _;

#[derive(Clone, PartialEq)]
enum Route {
    Home,
    Explore,
    Search(String),
    Library,
    Collection(Collection),
    /// Everything on one shelf, from its "Alle anzeigen".
    Shelf(Rc<Shelf>),
    Settings,
}

impl Route {
    /// What the page is called, for the way back to it.
    fn label(&self) -> String {
        match self {
            Route::Home => "Start".into(),
            Route::Explore => "Entdecken".into(),
            Route::Search(query) => format!("„{query}“"),
            Route::Library => "Bibliothek".into(),
            Route::Collection(collection) => collection.title.clone(),
            Route::Shelf(shelf) => shelf.title.clone(),
            Route::Settings => "Einstellungen".into(),
        }
    }
}

/// What the folder field in the sidebar is for.
#[derive(Clone, PartialEq)]
enum FolderEdit {
    /// A new folder, with this playlist in it.
    New { with: Option<String> },
    Rename(u64),
}

/// A playlist being dragged in the sidebar, to drop on a folder.
#[derive(Clone)]
struct DraggedPlaylist {
    browse_id: String,
    title: String,
}

/// The hover card of a playlist or folder in the collapsed sidebar.
#[derive(Clone)]
struct SidebarTip {
    thumbnail: Option<String>,
    folder: bool,
    title: String,
    /// What it is and how much is in it.
    detail: String,
    /// More lines: the folder it is in, or the playlists in a folder.
    extra: Vec<String>,
}

impl Render for SidebarTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let art = if self.folder {
            div()
                .size(px(48.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(p::hover())
                .child(Icon::new(IconName::Folder).size_5().text_color(p::muted()))
                .into_any_element()
        } else {
            cover(self.thumbnail.clone(), 48., false)
        };
        div()
            .flex()
            .items_start()
            .gap_3()
            .p_2()
            .max_w(px(300.))
            .rounded_lg()
            .bg(p::raised())
            .border_1()
            .border_color(p::border_strong())
            .shadow_lg()
            .child(art)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child(self.title.clone()))
                    .child(div().text_xs().text_color(p::muted()).child(self.detail.clone()))
                    .when(!self.extra.is_empty(), |d| {
                        d.child(
                            div()
                                .pt_1()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .children(self.extra.iter().map(|line| div().text_xs().truncate().text_color(p::faint()).child(line.clone()))),
                        )
                    }),
            )
    }
}

/// What follows the mouse while a playlist is dragged.
struct DragLabel(String);

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2p5()
            .py_1()
            .rounded_md()
            .bg(p::raised())
            .border_1()
            .border_color(p::border_strong())
            .shadow_md()
            .text_sm()
            .text_color(p::text())
            .child(self.0.clone())
    }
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

/// The parts of Settings, listed on its left.
#[derive(Clone, Copy, PartialEq)]
enum SettingsSection {
    General,
    Look,
    Integrations,
    Mods,
    Version,
}

impl SettingsSection {
    const ALL: [SettingsSection; 5] = [
        SettingsSection::General,
        SettingsSection::Look,
        SettingsSection::Integrations,
        SettingsSection::Mods,
        SettingsSection::Version,
    ];

    fn title(self) -> &'static str {
        match self {
            SettingsSection::General => "Allgemein",
            SettingsSection::Look => "Darstellung",
            SettingsSection::Integrations => "Integrationen",
            SettingsSection::Mods => "Mods & Downloads",
            SettingsSection::Version => "Version",
        }
    }

    fn icon(self) -> Lucide {
        match self {
            SettingsSection::General => Lucide::Settings,
            SettingsSection::Look => Lucide::Palette,
            SettingsSection::Integrations => Lucide::Cable,
            SettingsSection::Mods => Lucide::Puzzle,
            SettingsSection::Version => Lucide::CircleArrowUp,
        }
    }
}

/// Which bar the mouse is dragging in the player bar.
#[derive(Clone, Copy, PartialEq)]
enum BarDrag {
    Seek,
    Volume,
}

/// What a tile on a shelf stands for; each kind looks a little different.
#[derive(Clone, Copy, PartialEq)]
enum TileKind {
    Song,
    Album,
    Playlist,
    Artist,
}

impl TileKind {
    fn of(kind: &CollectionKind) -> Self {
        match kind {
            CollectionKind::Artist => TileKind::Artist,
            CollectionKind::Album => TileKind::Album,
            CollectionKind::Playlist | CollectionKind::Other => TileKind::Playlist,
        }
    }

    fn label(self) -> &'static str {
        match self {
            TileKind::Song => "Song",
            TileKind::Album => "Album",
            TileKind::Playlist => "Playlist",
            TileKind::Artist => "Künstler",
        }
    }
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
    /// Pages left by going back, for the forward arrow; a new page clears it.
    forward_stack: Vec<Route>,
    /// The signed-in account, for the button in the title bar.
    account: Option<api::Account>,
    /// Where each carousel is scrolled to, so its arrows can page it.
    shelf_scrolls: RefCell<HashMap<usize, ScrollHandle>>,
    /// How wide each carousel was last drawn, so it shows whole tiles only.
    shelf_widths: Rc<RefCell<HashMap<usize, f32>>>,
    /// One tile and its gap on each carousel, as last drawn.
    shelf_steps: RefCell<HashMap<usize, f32>>,
    _shelf_glide: Task<()>,
    _lyrics_glide: Task<()>,
    /// Everything on the shelf opened with "Alle anzeigen".
    shelf_page: Load<Rc<Vec<ShelfItem>>>,
    _shelf_page_task: Task<()>,
    /// The sidebar field for a new or renamed playlist folder.
    folder_input: Entity<InputState>,
    editing_folder: Option<FolderEdit>,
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
    /// The fullscreen player is open.
    fullscreen: bool,
    /// The width of the content card at the last frame.
    content_width: Rc<Cell<f32>>,
    queue_scroll: UniformListScrollHandle,
    /// The part of Settings that is open.
    settings_section: SettingsSection,
    /// The blurred cover behind the main content, and the song it belongs to.
    backdrop: Option<(String, Arc<RenderImage>)>,
    backdrop_for: Option<String>,
    _backdrop_task: Task<()>,
    /// Lyrics of the current song: `Ready(None)` when it has none.
    lyrics: Load<Option<Lyrics>>,
    /// The inline "new playlist" field, and the song to put in it.
    new_playlist_input: Entity<InputState>,
    creating_playlist: Option<Option<Track>>,

    player: PlayerState,
    like: Option<LikeStatus>,
    /// Where the song is being dragged to, 0..1, while the mouse holds the progress bar.
    seeking: Option<f32>,
    drag: Option<BarDrag>,
    seek_bounds: Rc<Cell<Bounds<Pixels>>>,
    volume_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The volume before muting with the speaker button.
    unmuted_volume: Option<u32>,

    notice: Option<String>,
    /// `YTM_SELFTEST=<query>`: search, play the first song muted, and log what happens.
    selftest: Option<String>,
    selftest_logged: i64,
    selftest_seeked: bool,

    _suggest_task: Task<()>,
    _search_task: Task<()>,
    _collection_task: Task<()>,
    _home_task: Task<()>,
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
    update_checking: bool,
    update_checked_at: Option<Instant>,
    /// The last check asked for by hand failed with this.
    update_error: Option<String>,
    update_progress: Option<Arc<Progress>>,
    _update_task: Task<()>,
    _save_window_task: Task<()>,
    discord: Option<Discord>,
    /// What Discord last heard: song, paused, and when the song (virtually) started.
    discord_sent: Option<(String, bool, f64)>,
    /// Where to continue the restored song once it is loaded.
    resume_at: Option<(String, f64)>,
    /// Between "sign out" and the music page coming back.
    signing_out: bool,
    /// The song the app last told the page to play, and when.
    play_requested: Option<(String, std::time::Instant)>,
    /// A song the page started on its own, while the app looks up its details.
    adopting: Option<String>,

    /// Synced-lyrics mod: time-stamped lines of the current song, `Ready(None)` when LRCLIB has none.
    synced: Load<Option<Rc<Vec<SyncedLine>>>>,
    synced_line: Option<usize>,
    lyrics_scroll: ScrollHandle,
    _synced_task: Task<()>,
    /// Taskbar mod.
    taskbar: Option<Taskbar>,
    _taskbar_task: Task<()>,
    /// Downloader mod.
    downloads: Downloader,
    /// Download states last seen, to announce the ones that just finished.
    download_seen: Vec<download::Status>,
    _download_poll: Task<()>,
    /// Whether the window has focus; song notifications only show when it does not.
    window_active: bool,
    _notify_task: Task<()>,
}

impl YtmApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let bridge = cx.new(|cx| Bridge::new(window, cx));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Songs, Alben, Künstler suchen"));
        let new_playlist_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name der Playlist"));
        let folder_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name des Ordners"));
        let settings = Settings::load();
        let initial_volume = settings.volume.min(100);
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        let (system_media, media_task) = if settings.system_media {
            Self::start_system_media(window, cx)
        } else {
            (None, Task::ready(()))
        };

        let subscriptions = vec![
            cx.subscribe_in(&bridge, window, Self::on_bridge_event),
            cx.observe_window_bounds(window, |this, window, cx| this.remember_window(window, cx)),
            cx.subscribe_in(&search_input, window, Self::on_search_input),
            cx.subscribe_in(&folder_input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let name = input.read(cx).value().trim().to_string();
                    if name.is_empty() {
                        this.editing_folder = None;
                    } else {
                        this.commit_folder_edit(name, cx);
                    }
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.editing_folder = None;
                    cx.notify();
                }
                _ => {}
            }),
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
        ];

        let (taskbar, taskbar_task) = match Taskbar::new(window) {
            Some((taskbar, mut events)) => {
                let task = cx.spawn(async move |this, cx| {
                    while let Some(event) = events.next().await {
                        let alive = this.update(cx, |this, cx| match event {
                            TaskbarEvent::Command(command) => this.on_media_command(command, cx),
                            TaskbarEvent::Recreated => {
                                if let Some(taskbar) = this.taskbar.as_mut() {
                                    taskbar.recreated();
                                }
                            }
                        });
                        if alive.is_err() {
                            break;
                        }
                    }
                });
                (Some(taskbar), task)
            }
            None => (None, Task::ready(())),
        };

        let session = Session::load();
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.observe_window_activation(window, |this, window, _| {
            this.window_active = window.is_window_active();
        }));
        subscriptions.push(cx.on_app_quit(|this, _| {
            this.save_session();
            async {}
        }));

        let mut this = Self {
            bridge,
            route: Route::Home,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            account: None,
            shelf_scrolls: RefCell::new(HashMap::new()),
            shelf_widths: Rc::new(RefCell::new(HashMap::new())),
            shelf_steps: RefCell::new(HashMap::new()),
            _shelf_glide: Task::ready(()),
            _lyrics_glide: Task::ready(()),
            shelf_page: Load::Idle,
            _shelf_page_task: Task::ready(()),
            folder_input,
            editing_folder: None,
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
            fullscreen: false,
            content_width: Rc::new(Cell::new(900.)),
            queue_scroll: UniformListScrollHandle::new(),
            settings_section: SettingsSection::General,
            backdrop: None,
            backdrop_for: None,
            _backdrop_task: Task::ready(()),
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
            update_checking: false,
            update_checked_at: None,
            update_error: None,
            update_progress: None,
            _update_task: Task::ready(()),
            _save_window_task: Task::ready(()),
            discord: None,
            discord_sent: None,
            resume_at: None,
            signing_out: false,
            play_requested: None,
            adopting: None,
            synced: Load::Idle,
            synced_line: None,
            lyrics_scroll: ScrollHandle::new(),
            _synced_task: Task::ready(()),
            taskbar,
            _taskbar_task: taskbar_task,
            downloads: Downloader::new(),
            download_seen: Vec::new(),
            _download_poll: Task::ready(()),
            window_active: true,
            _notify_task: Task::ready(()),
            like: None,
            seeking: None,
            drag: None,
            seek_bounds: Rc::new(Cell::new(Bounds::default())),
            volume_bounds: Rc::new(Cell::new(Bounds::default())),
            unmuted_volume: None,
            notice: None,
            selftest: std::env::var("YTM_SELFTEST").ok().filter(|q| !q.is_empty()),
            selftest_logged: -1,
            selftest_seeked: false,
            _suggest_task: Task::ready(()),
            _search_task: Task::ready(()),
            _collection_task: Task::ready(()),
            _home_task: Task::ready(()),
            _notice_task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        p::set_theme(this.settings.theme);
        register_fonts(cx);
        apply_accent(cx);
        p::set_glass(this.settings.ambient);
        if this.settings.resume_session {
            this.restore_session(session);
        }
        this.ensure_backdrop(cx);
        if this.settings.discord {
            this.discord = Some(Discord::start());
        }
        this.update_taskbar();
        if this.settings.always_on_top {
            crate::system::set_always_on_top(window, true);
        }
        this
    }

    /// Song notification mod: only while the app is in the background.
    fn notify_song(&mut self, track: &Track, cx: &mut Context<Self>) {
        if !self.settings.notifications || self.window_active || self.selftest.is_some() {
            return;
        }
        let track = track.clone();
        let client = cx.http_client();
        let fetch = cx.background_executor().spawn(async move {
            let cover = std::env::temp_dir().join("ytm-cover.jpg");
            let url = track.thumbnail.clone()?;
            let mut response = client.get(&url, gpui_kit::http_client::AsyncBody::empty(), true).await.ok()?;
            let mut bytes = Vec::new();
            futures::AsyncReadExt::read_to_end(response.body_mut(), &mut bytes).await.ok()?;
            std::fs::write(&cover, bytes).ok()?;
            Some(cover)
        });
        let (title, artists) = (track.title.clone(), track.artists.clone());
        self._notify_task = cx.spawn(async move |_, _| {
            let cover = fetch.await;
            crate::system::notify_song(&title, &artists, cover.as_deref());
        });
    }

    fn set_always_on_top(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.always_on_top = on;
        self.settings.save();
        crate::system::set_always_on_top(window, on);
        cx.notify();
    }

    fn set_start_with_windows(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.start_with_windows = on;
        self.settings.save();
        crate::system::set_start_with_windows(on);
        cx.notify();
    }

    fn start_route(&self) -> Route {
        match self.settings.start_page.as_str() {
            "explore" => Route::Explore,
            "library" if self.signed_in => Route::Library,
            "liked" if self.signed_in => Route::Collection(liked_songs()),
            _ => Route::Home,
        }
    }

    fn render_system_card(&self, window_on_top: bool, cx: &mut Context<Self>) -> AnyElement {
        let pages: [(&'static str, &'static str); 4] =
            [("home", "Start"), ("explore", "Entdecken"), ("library", "Bibliothek"), ("liked", "Lieblingssongs")];
        let page_buttons = div()
            .flex()
            .gap_1()
            .children(pages.into_iter().map(|(key, label)| {
                Button::new(SharedString::from(format!("start-page-{key}")))
                    .xsmall()
                    .map(|b| if self.settings.start_page == key { b.primary() } else { b.ghost() })
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.start_page = key.to_string();
                        this.settings.save();
                        cx.notify();
                    }))
            }))
            .into_any_element();
        settings_card(
            "Fenster & System",
            vec![
                settings_row("Startseite", "Mit welcher Seite die App öffnet.", page_buttons),
                settings_row(
                    "Benachrichtigungen",
                    "Zeigt den neuen Song, wenn die App im Hintergrund ist.",
                    Switch::new("system-notifications")
                        .checked(self.settings.notifications)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.settings.notifications = *checked;
                            this.settings.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                settings_row(
                    "Exponentielle Lautstärke",
                    "Feinere Abstufung bei leiser Musik. Wirkt nach einem Neustart.",
                    Switch::new("system-exp-volume")
                        .checked(self.settings.exponential_volume)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.settings.exponential_volume = *checked;
                            this.settings.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                settings_row(
                    "Immer im Vordergrund",
                    "Das Fenster bleibt über anderen Fenstern.",
                    Switch::new("system-on-top")
                        .checked(window_on_top)
                        .on_click(cx.listener(|this, checked: &bool, window, cx| this.set_always_on_top(*checked, window, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    "Mit Windows starten",
                    "Öffnet YTM bei der Anmeldung an Windows.",
                    Switch::new("system-autostart")
                        .checked(self.settings.start_with_windows)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_start_with_windows(*checked, cx)))
                        .into_any_element(),
                ),
            ],
        )
    }

    // ---- mods --------------------------------------------------------------

    /// Applies mod switches that take effect right away.
    fn mods_changed(&mut self, cx: &mut Context<Self>) {
        self.settings.save();
        if let Some(track) = self.current().cloned() {
            if self.settings.synced_lyrics {
                self.load_synced_lyrics(track, cx);
            } else {
                self.synced = Load::Idle;
                self._synced_task = Task::ready(());
            }
        }
        self.update_taskbar();
        cx.notify();
    }

    fn update_taskbar(&mut self) {
        let visible = self.settings.taskbar_buttons && self.current().is_some();
        let playing = !self.player.paused;
        if let Some(taskbar) = self.taskbar.as_mut() {
            taskbar.show(visible, playing);
        }
    }

    fn load_synced_lyrics(&mut self, track: Track, cx: &mut Context<Self>) {
        self.synced_line = None;
        if !self.settings.synced_lyrics {
            self.synced = Load::Idle;
            return;
        }
        self.synced = Load::Loading;
        let client = cx.http_client();
        let duration = if self.song_loaded() { self.player.duration } else { 0. };
        let fetch = cx.background_executor().spawn(lyrics::fetch(client, track.clone(), duration));
        self._synced_task = cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                if this.current().map(|t| &t.video_id) != Some(&track.video_id) {
                    return;
                }
                this.synced = match result {
                    Ok(lines) => {
                        log::info!(
                            "synced lyrics: {}",
                            lines.as_ref().map_or("none".to_string(), |l| format!("{} lines", l.len()))
                        );
                        Load::Ready(lines.filter(|l| !l.is_empty()).map(Rc::new))
                    }
                    Err(err) => {
                        log::warn!("synced lyrics failed: {err:#}");
                        Load::Ready(None)
                    }
                };
                cx.notify();
            })
            .ok();
        });
    }

    /// Follows the song with the highlighted line and keeps it in view.
    fn follow_synced_line(&mut self, cx: &mut Context<Self>) {
        let Load::Ready(Some(lines)) = &self.synced else { return };
        if !self.song_loaded() {
            return;
        }
        let line = lyrics::current_line(lines, self.player.time);
        if line != self.synced_line {
            self.synced_line = line;
            // Child 0 is the source note; lines start at 1. Keep two lines of context above.
            let ix = line.map_or(0, |l| l + 1).saturating_sub(2);
            let handle = self.lyrics_scroll.clone();
            match handle.bounds_for_item(ix) {
                // Glide there, as the page scrolls.
                Some(item) if handle.bounds().size.height > px(0.) => {
                    let max = handle.max_offset().y;
                    let to = (handle.bounds().top() - item.top()).clamp(-max, px(0.));
                    let x = handle.offset().x;
                    self._lyrics_glide = glide(handle, point(x, to), 0.45, cx);
                }
                // Not laid out yet: jump.
                _ => handle.scroll_to_top_of_item(ix),
            }
        }
    }

    fn download_dir(&self) -> std::path::PathBuf {
        std::env::var_os("YTM_DOWNLOAD_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| self.settings.download_dir.clone())
            .unwrap_or_else(download::default_dir)
    }

    fn download(&mut self, tracks: Vec<Track>, cx: &mut Context<Self>) {
        if download::find_ytdlp().is_none() {
            self.show_notice("Für Downloads bitte yt-dlp installieren: winget install yt-dlp", cx);
            return;
        }
        let dir = self.download_dir();
        let added = tracks.into_iter().filter(|track| self.downloads.add(track.clone(), dir.clone())).count();
        match added {
            0 => self.show_notice("Schon in den Downloads", cx),
            1 => self.show_notice("Download gestartet", cx),
            n => self.show_notice(format!("{n} Songs werden heruntergeladen"), cx),
        }
        self.watch_downloads(cx);
    }

    /// Refreshes download progress twice a second while anything is running.
    fn watch_downloads(&mut self, cx: &mut Context<Self>) {
        self._download_poll = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let keep_going = this
                .update(cx, |this, cx| {
                    let statuses: Vec<download::Status> = this.downloads.jobs.iter().map(|job| job.status()).collect();
                    for (ix, status) in statuses.iter().enumerate() {
                        let before = this.download_seen.get(ix);
                        if before == Some(status) {
                            continue;
                        }
                        let title = this.downloads.jobs[ix].track.title.clone();
                        match status {
                            download::Status::Done(_) => this.show_notice(format!("Gespeichert: {title}"), cx),
                            download::Status::Failed(err) => this.show_notice(format!("Download fehlgeschlagen: {err}"), cx),
                            _ => {}
                        }
                    }
                    this.download_seen = statuses;
                    cx.notify();
                    this.downloads.active() > 0
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        });
    }

    fn open_download_dir(&mut self, cx: &mut Context<Self>) {
        let dir = self.download_dir();
        let _ = std::fs::create_dir_all(&dir);
        cx.open_url(&format!("file:///{}", dir.display().to_string().replace('\\', "/")));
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
        let video_id = self.queue[index].video_id.clone();
        self.resume_at = (session.position > 1.).then_some((video_id, session.position));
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

    fn start_system_media(window: &mut Window, cx: &mut Context<Self>) -> (Option<SystemMedia>, Task<()>) {
        match SystemMedia::new(window) {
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
        }
    }

    fn set_system_media(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.system_media = enabled;
        self.settings.save();
        self.system_media = None;
        self._media_task = Task::ready(());
        self.media_reported = None;
        self.media_metadata = None;
        if enabled {
            let (media, task) = Self::start_system_media(window, cx);
            self.system_media = media;
            self._media_task = task;
            self.report_to_system(cx);
        }
        cx.notify();
    }

    fn set_resume_session(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.resume_session = enabled;
        self.settings.save();
        cx.notify();
    }

    fn set_auto_update(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.settings.auto_update = enabled;
        self.settings.save();
        if enabled {
            self.watch_for_updates(false, cx);
        } else {
            self._update_task = Task::ready(());
        }
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.signing_out = true;
        self.signed_in = false;
        self.library = Load::Idle;
        self.account = None;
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

    fn on_bridge_event(&mut self, _: &Entity<Bridge>, event: &BridgeEvent, _: &mut Window, cx: &mut Context<Self>) {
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
                    self.load_account(cx);
                }
                if first_load && self.selftest.is_none() {
                    let start = self.start_route();
                    if start != Route::Home {
                        self.route = start.clone();
                        self.open_route(start, cx);
                    }
                }
                if first_load && self.settings.auto_update && std::env::var_os("YTM_NO_UPDATE").is_none() {
                    self.watch_for_updates(false, cx);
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
                // A song the page loaded gaplessly reports only what it has buffered so far.
                if let Some(listed) = self
                    .current()
                    .filter(|t| state.video_id.as_deref() == Some(t.video_id.as_str()))
                    .and_then(|t| t.duration.as_deref())
                    .and_then(lyrics::parse_duration)
                {
                    if listed > 0. && (self.player.duration - listed).abs() > 2. {
                        self.player.duration = listed;
                    }
                }
                if let Some((video_id, position)) = self.resume_at.clone() {
                    let restored_plays = self.current().is_some_and(|t| t.video_id == video_id);
                    if restored_plays && self.song_loaded() && state.duration > 0. && !state.ad {
                        self.resume_at = None;
                        self.bridge.update(cx, |b, cx| b.seek(position, cx));
                    }
                }
                self.follow_page(cx);
                self.report_to_system(cx);
                self.report_to_discord();
                self.follow_synced_line(cx);
                self.update_taskbar();
            }
            BridgeEvent::Notice(text) => self.show_notice(format!("YouTube Music: {text}"), cx),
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

    /// The start page, then the parts YouTube Music adds while you scroll (listen again,
    /// covers, from your library, …), one after another until there are no more.
    fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home = Load::Loading;
        let request = self.request(api::home_request(), cx);
        self._home_task = cx.spawn(async move |this, cx| {
            let result = request.await;
            let mut continuation = None;
            this.update(cx, |this, cx| {
                this.home = match result {
                    Ok(value) => {
                        let shelves = api::parse_home(&value);
                        continuation = api::home_continuation(&value);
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

            let mut pages = 0;
            while let Some(token) = continuation.take() {
                pages += 1;
                if pages > 20 {
                    break;
                }
                let Ok(request) = this.update(cx, |this, cx| {
                    let (endpoint, body) = api::continuation_request(&token);
                    this.request((&endpoint, body), cx)
                }) else {
                    return;
                };
                let Ok(value) = request.await else { break };
                let more = api::parse_home(&value);
                continuation = api::home_continuation(&value);
                let keep_going = this
                    .update(cx, |this, cx| {
                        let Load::Ready(shelves) = &mut this.home else { return false };
                        shelves.extend(more);
                        log::info!("home: now {} shelves", shelves.len());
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
        log::info!("navigate: {} -> {} ({} back)", previous.label(), route.label(), self.back_stack.len() + 1);
        self.back_stack.push(previous);
        self.forward_stack.clear();
        self.show_suggestions = false;
        self.open_route(route, cx);
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.back_stack.pop() {
            log::info!("back: {} -> {} ({} back)", self.route.label(), route.label(), self.back_stack.len());
            let left = std::mem::replace(&mut self.route, route.clone());
            self.forward_stack.push(left);
            self.show_suggestions = false;
            self.open_route(route, cx);
        }
    }

    fn go_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(route) = self.forward_stack.pop() {
            let left = std::mem::replace(&mut self.route, route.clone());
            self.back_stack.push(left);
            self.show_suggestions = false;
            self.open_route(route, cx);
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        self.settings.save();
        cx.notify();
    }

    fn load_account(&mut self, cx: &mut Context<Self>) {
        if !self.signed_in {
            self.account = None;
            return;
        }
        let request = self.request(api::account_request(), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        this.account = api::parse_account(&value);
                        if this.account.is_none() {
                            log::warn!("account menu has no account header");
                        }
                    }
                    Err(err) => log::warn!("account failed: {err:#}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ---- carousels -------------------------------------------------------

    fn shelf_scroll(&self, key: usize) -> ScrollHandle {
        self.shelf_scrolls.borrow_mut().entry(key).or_insert_with(ScrollHandle::new).clone()
    }

    /// Keeps a carousel on the same first tile when its tiles change size.
    fn keep_shelf_aligned(&self, key: usize, step: f32) {
        let previous = self.shelf_steps.borrow_mut().insert(key, step);
        let Some(previous) = previous.filter(|p| (p - step).abs() > 0.5 && *p > 0.) else { return };
        let handle = self.shelf_scroll(key);
        let first = (-handle.offset().x.as_f32() / previous).round();
        let y = handle.offset().y;
        handle.set_offset(point(px(-(first * step)), y));
    }

    /// Whether a carousel can go back, and forward. One not measured yet can go forward.
    fn shelf_can_page(&self, key: usize) -> (bool, bool) {
        let handle = self.shelf_scroll(key);
        let scrolled = -handle.offset().x.as_f32();
        let max = handle.max_offset().x.as_f32();
        let measured = handle.bounds().size.width.as_f32() > 0.;
        (scrolled > 1., !measured || scrolled < max - 1.)
    }

    /// Pages a carousel by as many whole tiles as fit, gliding there.
    fn page_shelf(&mut self, key: usize, forward: bool, cx: &mut Context<Self>) {
        let handle = self.shelf_scroll(key);
        let width = handle.bounds().size.width.as_f32();
        let max = handle.max_offset().x.as_f32();
        if width <= 0. || max <= 0. {
            return;
        }
        // One tile and its gap, from the first two tiles, so a page ends on a tile's edge.
        let step = match (handle.bounds_for_item(0), handle.bounds_for_item(1)) {
            (Some(a), Some(b)) if b.origin.x > a.origin.x => (b.origin.x - a.origin.x).as_f32(),
            _ => width,
        };
        // Tiles fill the width exactly, gaps between them only: so many tiles are in view.
        let tile = handle.bounds_for_item(0).map_or(step, |b| b.size.width.as_f32());
        let page = step * ((width + step - tile) / step + 0.01).floor().max(1.);
        let from = -handle.offset().x.as_f32();
        let snapped = (from / step).round() * step;
        let to = if forward { snapped + page } else { snapped - page }.clamp(0., max);
        if (to - from).abs() < 1. {
            return;
        }
        let y = handle.offset().y;
        self._shelf_glide = glide(handle, point(px(-to), y), 0.32, cx);
    }

    /// Loads the page behind a shelf's "More" button; without one, the shelf is all there is.
    fn load_shelf_page(&mut self, shelf: Rc<Shelf>, cx: &mut Context<Self>) {
        let Some((browse_id, params)) = shelf.more.clone() else {
            self.shelf_page = Load::Ready(Rc::new(shelf.items.clone()));
            return;
        };
        self.shelf_page = Load::Loading;
        let request = self.request(api::browse_with_params_request(&browse_id, params.as_deref()), cx);
        self._shelf_page_task = cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let items = match result {
                    Ok(value) => api::parse_shelf_page(&value),
                    Err(err) => {
                        log::warn!("shelf page '{}' failed: {err:#}", shelf.title);
                        Vec::new()
                    }
                };
                log::info!("shelf page '{}': {} items ({} on the shelf)", shelf.title, items.len(), shelf.items.len());
                let items = if items.len() >= shelf.items.len() { items } else { shelf.items.clone() };
                this.shelf_page = Load::Ready(Rc::new(items));
                cx.notify();
            })
            .ok();
        });
    }

    // ---- playlist folders ------------------------------------------------

    fn start_new_folder(&mut self, with: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed = false;
        self.creating_playlist = None;
        self.editing_folder = Some(FolderEdit::New { with });
        self.folder_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn start_rename_folder(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.settings.folders.iter().find(|f| f.id == id).map(|f| f.name.clone()) else { return };
        self.settings.sidebar_collapsed = false;
        self.editing_folder = Some(FolderEdit::Rename(id));
        self.folder_input.update(cx, |state, cx| {
            state.set_value(name, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn commit_folder_edit(&mut self, name: String, cx: &mut Context<Self>) {
        match self.editing_folder.take() {
            Some(FolderEdit::New { with }) => {
                let id = self.settings.folders.iter().map(|f| f.id).max().unwrap_or(0) + 1;
                if let Some(playlist) = &with {
                    for folder in &mut self.settings.folders {
                        folder.playlists.retain(|p| p != playlist);
                    }
                }
                self.settings.folders.push(PlaylistFolder { id, name, playlists: with.into_iter().collect(), open: true });
            }
            Some(FolderEdit::Rename(id)) => {
                if let Some(folder) = self.settings.folders.iter_mut().find(|f| f.id == id) {
                    folder.name = name;
                }
            }
            None => return,
        }
        self.settings.save();
        cx.notify();
    }

    /// Removes a folder; its playlists go back to the top level.
    fn delete_folder(&mut self, id: u64, cx: &mut Context<Self>) {
        self.settings.folders.retain(|f| f.id != id);
        self.settings.save();
        cx.notify();
    }

    fn toggle_folder(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(folder) = self.settings.folders.iter_mut().find(|f| f.id == id) {
            folder.open = !folder.open;
            self.settings.save();
            cx.notify();
        }
    }

    /// Puts a playlist into a folder, or back to the top level with `None`.
    fn move_to_folder(&mut self, playlist: String, folder: Option<u64>, cx: &mut Context<Self>) {
        for f in &mut self.settings.folders {
            f.playlists.retain(|p| *p != playlist);
        }
        if let Some(f) = folder.and_then(|id| self.settings.folders.iter_mut().find(|f| f.id == id)) {
            f.playlists.push(playlist);
            f.open = true;
        }
        self.settings.save();
        cx.notify();
    }

    fn open_route(&mut self, route: Route, cx: &mut Context<Self>) {
        match route {
            Route::Search(query) => self.run_search(query, cx),
            Route::Collection(collection) => {
                // Carousels on a collection page start at their beginning on every new page.
                self.shelf_scrolls.borrow_mut().retain(|key, _| *key < 1000);
                self.load_collection(collection, cx)
            }
            Route::Library => self.load_library(cx),
            Route::Shelf(shelf) => self.load_shelf_page(shelf, cx),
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
                            if std::env::var_os("YTM_DOWNLOAD_DIR").is_some() {
                                if let Some(first) = results.tracks.first().cloned() {
                                    this.download(vec![first], cx);
                                }
                            }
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
            "left" if keystroke.modifiers.alt => self.go_back(cx),
            "right" if keystroke.modifiers.alt => self.go_forward(cx),
            "b" if ctrl => self.toggle_sidebar(cx),
            "k" | "f" | "l" if ctrl => {
                self.search_input.update(cx, |state, cx| state.focus(window, cx));
                self.show_suggestions = true;
            }
            "escape" if typing => {
                window.focus(&self.focus_handle, cx);
                self.show_suggestions = false;
            }
            "escape" if self.fullscreen => self.fullscreen = false,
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
        // The saved position belongs to the restored song only.
        if self.resume_at.as_ref().is_some_and(|(id, _)| *id != track.video_id) {
            self.resume_at = None;
        }
        let playlist_id = match &self.queue_source {
            QueueSource::List { playlist_id } => playlist_id.clone(),
            QueueSource::Radio => None,
        };
        self.like = None;
        self.lyrics = Load::Loading;
        self.load_synced_lyrics(track.clone(), cx);
        self.notify_song(&track, cx);
        self.ensure_backdrop(cx);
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
        // Only a song that actually plays counts: the page may have another one cued.
        if self.player.ad || self.player.paused || self.resume_at.is_some() {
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
        if self.queue.get(index + 1).is_some_and(|t| t.video_id == page_id) {
            log::info!("the page moved on to the next song; following");
            self.queue_index = Some(index + 1);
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
        // The queue is over and YouTube Music's autoplay goes on: keep that song in the queue,
        // or stop there when the autoplay mod is off.
        if !self.settings.autoplay {
            if !self.player.paused {
                log::info!("queue finished; autoplay is off");
                self.bridge.update(cx, |b, cx| b.toggle(cx));
            }
            return;
        }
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
        // The queue opens at the playing song.
        if self.side_panel == Some(SidePanel::Queue) {
            if let Some(index) = self.queue_index {
                self.queue_scroll.scroll_to_item(index, ScrollStrategy::Top);
            }
        }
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

    /// Checks GitHub now and then every six hours. A check asked for by hand shows its errors.
    fn watch_for_updates(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        if matches!(self.update, UpdateState::Installing(_) | UpdateState::Ready(_)) {
            return;
        }
        let client = cx.http_client();
        self.update_checking = true;
        self.update_error = None;
        cx.notify();
        let mut show_errors = by_hand;
        self._update_task = cx.spawn(async move |this, cx| loop {
            let result = updater::check(client.clone()).await;
            let still_open = this
                .update(cx, |this, cx| {
                    this.update_checking = false;
                    this.update_checked_at = Some(Instant::now());
                    match result {
                        Ok(Some(release)) => {
                            log::info!("update available: {}", release.version);
                            if matches!(this.update, UpdateState::Idle | UpdateState::Available(_) | UpdateState::Failed(_)) {
                                this.update = UpdateState::Available(release);
                            }
                        }
                        Ok(None) => {
                            log::info!("no update; this is {}", updater::current_version());
                            if matches!(this.update, UpdateState::Available(_) | UpdateState::Failed(_)) {
                                this.update = UpdateState::Idle;
                            }
                        }
                        Err(err) => {
                            log::warn!("update check failed: {err:#}");
                            if show_errors {
                                this.update_error = Some(format!("{err:#}"));
                            }
                        }
                    }
                    cx.notify();
                })
                .is_ok();
            if !still_open {
                break;
            }
            show_errors = false;
            cx.background_executor().timer(Duration::from_secs(6 * 60 * 60)).await;
            if this.update(cx, |this, cx| { this.update_checking = true; cx.notify() }).is_err() {
                break;
            }
        });
    }

    fn install_update(&mut self, cx: &mut Context<Self>) {
        let release = match std::mem::replace(&mut self.update, UpdateState::Idle) {
            UpdateState::Available(release) => release,
            other => {
                self.update = other;
                return;
            }
        };
        self.update = UpdateState::Installing(release.clone());
        let progress = Arc::new(Progress::default());
        self.update_progress = Some(progress.clone());
        let client = cx.http_client();
        let install = cx.background_executor().spawn(updater::install(client, release.clone(), progress));
        // Redraws the progress bar while the download runs.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            let running = this
                .update(cx, |this, cx| {
                    cx.notify();
                    matches!(this.update, UpdateState::Installing(_))
                })
                .unwrap_or(false);
            if !running {
                break;
            }
        })
        .detach();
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

    /// A quiet line in the sidebar while a new version is out; the details are in Settings.
    fn render_update_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, busy) = match &self.update {
            UpdateState::Idle => return None,
            UpdateState::Available(release) => (format!("Version {} ist da", release.version), false),
            UpdateState::Installing(release) => (format!("Version {} wird geladen …", release.version), true),
            UpdateState::Ready(release) => (format!("Version {} · neu starten", release.version), false),
            UpdateState::Failed(_) => ("Update fehlgeschlagen".into(), false),
        };
        Some(
            div()
                .id("update-line")
                .mx_2()
                .mb_2()
                .px_2p5()
                .h(px(34.))
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .bg(p::accent_soft())
                .text_xs()
                .text_color(p::text())
                .hover(|d| d.bg(p::active()))
                .child(if busy {
                    logo_loader("update-loader", px(14.))
                } else {
                    Icon::new(Lucide::CircleArrowUp).size_3p5().text_color(p::accent()).into_any_element()
                })
                .child(div().flex_1().min_w_0().truncate().child(text))
                .on_click(cx.listener(|this, _, _, cx| this.navigate(Route::Settings, cx)))
                .into_any_element(),
        )
    }

    // ---- progress and volume bars -------------------------------------------

    fn bar_fraction(bounds: Bounds<Pixels>, position: Point<Pixels>) -> f32 {
        if bounds.size.width <= px(1.) {
            return 0.;
        }
        ((position.x - bounds.origin.x) / bounds.size.width).clamp(0., 1.)
    }

    fn start_drag(&mut self, drag: BarDrag, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.drag = Some(drag);
        self.move_drag(position, cx);
    }

    fn move_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        match self.drag {
            Some(BarDrag::Seek) => self.seeking = Some(Self::bar_fraction(self.seek_bounds.get(), position)),
            Some(BarDrag::Volume) => {
                let percent = (Self::bar_fraction(self.volume_bounds.get(), position) * 100.).round() as u32;
                self.set_volume(percent, cx);
            }
            None => return,
        }
        cx.notify();
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(BarDrag::Seek) => {
                if let Some(fraction) = self.seeking.take() {
                    let seconds = fraction as f64 * self.player.duration;
                    self.player.time = seconds;
                    self.bridge.update(cx, |b, cx| b.seek(seconds, cx));
                }
            }
            Some(BarDrag::Volume) => {
                self.settings.volume = self.player.volume;
                self.settings.save();
            }
            None => return,
        }
        cx.notify();
    }

    fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        let percent = percent.min(100);
        self.player.volume = percent;
        if percent > 0 {
            self.unmuted_volume = None;
        }
        self.bridge.update(cx, |b, cx| b.set_volume(percent, cx));
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        if self.player.volume > 0 {
            let before = self.player.volume;
            self.set_volume(0, cx);
            self.unmuted_volume = Some(before);
        } else {
            let restore = self.unmuted_volume.take().unwrap_or(60);
            self.set_volume(restore, cx);
        }
        self.settings.volume = self.player.volume;
        self.settings.save();
        cx.notify();
    }

    /// A thin bar that grows and shows its knob under the mouse; click or drag to set it.
    fn render_bar(
        &self,
        id: &'static str,
        fraction: f32,
        bounds: Rc<Cell<Bounds<Pixels>>>,
        drag: BarDrag,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.drag == Some(drag);
        let fraction = fraction.clamp(0., 1.);
        let fill = if active {
            p::accent()
        } else if enabled {
            p::text()
        } else {
            p::faint()
        };
        div()
            .id(id)
            .group(id)
            .relative()
            .flex()
            .items_center()
            .h(px(16.))
            .w_full()
            .when(enabled, |d| d.cursor_pointer())
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(
                div()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .overflow_hidden()
                    .bg(p::track())
                    .when(enabled, |d| d.group_hover(id, |d| d.h(px(5.))))
                    .when(active, |d| d.h(px(5.)))
                    .child(
                        div()
                            .h_full()
                            .w(relative(fraction))
                            .rounded_full()
                            .bg(fill)
                            .when(enabled, |d| d.group_hover(id, |d| d.bg(p::accent()))),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(relative(fraction))
                    .ml(px(-6.))
                    .size(px(12.))
                    .rounded_full()
                    .bg(p::text())
                    .shadow_sm()
                    .invisible()
                    .when(enabled, |d| d.group_hover(id, |d| d.visible()))
                    .when(active, |d| d.visible()),
            )
            .when(enabled, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.start_drag(drag, event.position, cx);
                    }),
                )
            })
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.current().is_none() {
            return;
        }
        // During an ad the page reports the ad's video, which is not "another song".
        if !self.song_loaded() && !self.player.ad {
            // The page holds no song or another one (restored session, or it changed while
            // paused): load the app's song instead of resuming whatever the page has.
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
        } else if self.settings.autoplay {
            self.continue_with_radio(cx);
        }
    }

    /// Autoplay mod: the queue is over, so add the last song's radio and keep going.
    fn continue_with_radio(&mut self, cx: &mut Context<Self>) {
        let Some(last) = self.current().cloned() else { return };
        let request = self.request(api::next_request(&last.video_id, None), cx);
        cx.spawn(async move |this, cx| {
            let Ok(value) = request.await else { return };
            let radio = api::parse_next(&value).tracks;
            this.update(cx, |this, cx| {
                if this.current().map(|t| &t.video_id) != Some(&last.video_id) {
                    return;
                }
                let known: Vec<String> = this.queue.iter().map(|t| t.video_id.clone()).collect();
                let fresh: Vec<Track> = radio.into_iter().filter(|t| !known.contains(&t.video_id)).collect();
                if fresh.is_empty() {
                    return;
                }
                log::info!("autoplay: {} similar songs after the queue", fresh.len());
                let mut queue = (*this.queue).clone();
                queue.extend(fresh);
                this.queue = Rc::new(queue);
                this.queue_index = this.queue_index.map(|i| i + 1);
                this.play_current(cx);
            })
            .ok();
        })
        .detach();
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
        let status = if self.like == Some(LikeStatus::Like) { LikeStatus::Indifferent } else { LikeStatus::Like };
        self.rate(track, status, cx);
    }

    fn toggle_dislike(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.current().cloned() else { return };
        let status = if self.like == Some(LikeStatus::Dislike) { LikeStatus::Indifferent } else { LikeStatus::Dislike };
        self.rate(track, status, cx);
    }

    /// Likes, dislikes or clears a song. A disliked song that is playing is skipped, as
    /// YouTube Music does.
    fn rate(&mut self, track: Track, status: LikeStatus, cx: &mut Context<Self>) {
        if !self.signed_in {
            self.show_notice("Zum Bewerten bitte anmelden", cx);
            return;
        }
        let is_current = self.current().is_some_and(|t| t.video_id == track.video_id);
        if is_current {
            self.like = Some(status);
        }
        let request = self.request(api::rate_request(&track.video_id, status), cx);
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| this.show_notice(format!("Bewerten fehlgeschlagen: {err}"), cx)).ok();
            }
        })
        .detach();
        let notice = match status {
            LikeStatus::Like => "Zu deinen Lieblingssongs hinzugefügt",
            LikeStatus::Dislike => "Gefällt dir nicht – kommt seltener",
            LikeStatus::Indifferent => "Bewertung entfernt",
        };
        self.show_notice(notice, cx);
        if is_current && status == LikeStatus::Dislike {
            self.next(cx);
        }
        cx.notify();
    }

    fn copy_link(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.show_notice("Link kopiert", cx);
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

    fn sidebar_width(&self) -> f32 {
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        if self.settings.sidebar_collapsed { m.collapsed_width } else { m.width }
    }

    /// One playlist in the sidebar: cover and name, or the cover alone when collapsed.
    fn render_sidebar_playlist(&self, playlist: &Collection, in_folder: Option<u64>, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = self.settings.sidebar_collapsed;
        let active = matches!(&self.route, Route::Collection(c) if c.browse_id == playlist.browse_id);
        let target = playlist.clone();
        let dragged = DraggedPlaylist { browse_id: playlist.browse_id.clone(), title: playlist.title.clone() };
        let title = playlist.title.clone();
        let folders: Vec<(u64, String)> = self.settings.folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let browse_id = playlist.browse_id.clone();
        let this = cx.entity().downgrade();
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        div()
            .id(ElementId::Name(format!("sidebar-playlist-{}", playlist.browse_id).into()))
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(m.row_height))
            .rounded_md()
            .cursor_pointer()
            .when(active, |d| d.bg(p::active()))
            .hover(|d| d.bg(p::hover()))
            .map(|d| if collapsed { d.justify_center() } else { d.px_1p5().when(in_folder.is_some(), |d| d.pl_5()) })
            .child(cover(playlist.thumbnail.clone(), m.cover, false))
            .when(!collapsed, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(m.title_text))
                                .truncate()
                                .text_color(if active { p::accent() } else { p::text() })
                                .child(playlist.title.clone()),
                        )
                        .when(!playlist.subtitle.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(m.sub_text))
                                    .truncate()
                                    .text_color(p::faint())
                                    .child(playlist.subtitle.replace(" • ", " · ")),
                            )
                        }),
                )
            })
            .when(collapsed, |d| {
                let subtitle = playlist.subtitle.replace(" • ", " · ");
                let detail = if subtitle.is_empty() {
                    "Playlist".to_string()
                } else if subtitle.contains("Playlist") {
                    subtitle
                } else {
                    format!("Playlist · {subtitle}")
                };
                let folder = in_folder
                    .and_then(|id| self.settings.folders.iter().find(|f| f.id == id))
                    .map(|f| format!("Im Ordner „{}“", f.name));
                let tip = SidebarTip {
                    thumbnail: playlist.thumbnail.clone(),
                    folder: false,
                    title: title.clone(),
                    detail,
                    extra: folder.into_iter().collect(),
                };
                d.tooltip(move |_, cx| cx.new(|_| tip.clone()).into())
            })
            .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| DragLabel(dragged.title.clone())))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
            .context_menu(move |menu, window, cx| {
                let this = this.clone();
                let browse_id = browse_id.clone();
                let folders = folders.clone();
                menu.submenu_with_icon(Some(Icon::new(Lucide::FolderInput)), "In Ordner verschieben", window, cx, move |mut sub, _, _| {
                    let (t, id) = (this.clone(), browse_id.clone());
                    sub = sub.item(PopupMenuItem::new("Neuer Ordner …").icon(Icon::new(Lucide::FolderPlus)).on_click(
                        move |_, window, cx| {
                            t.update(cx, |this, cx| this.start_new_folder(Some(id.clone()), window, cx)).ok();
                        },
                    ));
                    if !folders.is_empty() {
                        sub = sub.separator();
                    }
                    for (folder_id, name) in folders.iter().cloned() {
                        let (t, id) = (this.clone(), browse_id.clone());
                        sub = sub.item(
                            PopupMenuItem::new(name)
                                .icon(Icon::new(IconName::Folder))
                                .disabled(in_folder == Some(folder_id))
                                .on_click(move |_, _, cx| {
                                    t.update(cx, |this, cx| this.move_to_folder(id.clone(), Some(folder_id), cx)).ok();
                                }),
                        );
                    }
                    if in_folder.is_some() {
                        let (t, id) = (this.clone(), browse_id.clone());
                        sub = sub.separator().item(PopupMenuItem::new("Aus dem Ordner nehmen").icon(Icon::new(Lucide::X)).on_click(move |_, _, cx| {
                            t.update(cx, |this, cx| this.move_to_folder(id.clone(), None, cx)).ok();
                        }));
                    }
                    sub
                })
            })
            .into_any_element()
    }

    /// A folder row: opens and closes, takes dropped playlists, renames and deletes from its menu.
    fn render_sidebar_folder(&self, folder: &PlaylistFolder, names: Vec<String>, cx: &mut Context<Self>) -> AnyElement {
        let count = names.len();
        let collapsed = self.settings.sidebar_collapsed;
        let id = folder.id;
        let name = folder.name.clone();
        let this = cx.entity().downgrade();
        let renaming = self.editing_folder == Some(FolderEdit::Rename(id));
        if renaming && !collapsed {
            return div().px_1().py_1().flex_none().child(Input::new(&self.folder_input).small()).into_any_element();
        }
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        div()
            .id(ElementId::NamedInteger("sidebar-folder".into(), id))
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(m.row_height))
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(p::hover()))
            .drag_over::<DraggedPlaylist>(|style, _, _, _| style.bg(p::active()))
            .map(|d| if collapsed { d.justify_center() } else { d.px_1p5() })
            .child(
                div()
                    .size(px(m.cover))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .bg(p::raised())
                    .child(
                        Icon::new(if folder.open { IconName::FolderOpen } else { IconName::Folder })
                            .size_4()
                            .text_color(p::muted()),
                    ),
            )
            .when(!collapsed, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(m.title_text)).truncate().text_color(p::text()).child(folder.name.clone()))
                        .child(
                            div()
                                .text_size(px(m.sub_text))
                                .text_color(p::faint())
                                .child(if count == 1 { "1 Playlist".to_string() } else { format!("{count} Playlists") }),
                        ),
                )
                .child(
                    Icon::new(if folder.open { IconName::ChevronDown } else { IconName::ChevronRight })
                        .size_3p5()
                        .mr_1()
                        .text_color(p::faint()),
                )
            })
            .when(collapsed, |d| {
                const SHOWN: usize = 6;
                let mut extra: Vec<String> = names.iter().take(SHOWN).cloned().collect();
                if names.len() > SHOWN {
                    extra.push(format!("und {} weitere", names.len() - SHOWN));
                }
                let tip = SidebarTip {
                    thumbnail: None,
                    folder: true,
                    title: name.clone(),
                    detail: if count == 1 { "Ordner · 1 Playlist".to_string() } else { format!("Ordner · {count} Playlists") },
                    extra,
                };
                d.tooltip(move |_, cx| cx.new(|_| tip.clone()).into())
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedPlaylist, _, cx| {
                this.move_to_folder(dragged.browse_id.clone(), Some(id), cx)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(id, cx)))
            .context_menu(move |menu, _, _| {
                let (rename, delete) = (this.clone(), this.clone());
                menu.item(PopupMenuItem::new("Umbenennen").icon(Icon::new(Lucide::Pencil)).on_click(move |_, window, cx| {
                    rename.update(cx, |this, cx| this.start_rename_folder(id, window, cx)).ok();
                }))
                .item(PopupMenuItem::new("Ordner löschen").icon(Icon::new(Lucide::Trash)).on_click(move |_, _, cx| {
                    delete.update(cx, |this, cx| this.delete_folder(id, cx)).ok();
                }))
            })
            .into_any_element()
    }

    /// The sidebar's header: "Playlists", and on hover the icon turns into the collapse control.
    /// Collapsed, the icon alone expands it again.
    fn render_collapse_toggle(&self, collapsed: bool, cx: &mut Context<Self>) -> AnyElement {
        let hint = if collapsed { "Seitenleiste ausklappen (Strg+B)" } else { "Seitenleiste einklappen (Strg+B)" };
        let swap = |rest: Lucide, hover: IconName| {
            div()
                .relative()
                .size_4()
                .flex_none()
                .child(div().absolute().top_0().left_0().group_hover("collapse-toggle", |d| d.invisible()).child(Icon::new(rest).size_4()))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .invisible()
                        .group_hover("collapse-toggle", |d| d.visible())
                        .child(Icon::new(hover).size_4()),
                )
        };
        div()
            .id("collapse-toggle")
            .group("collapse-toggle")
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.))
            .px_2()
            .rounded_md()
            .cursor_pointer()
            .text_sm()
            .font_weight(FontWeight::MEDIUM)
            .text_color(p::muted())
            .hover(|d| d.text_color(p::text()).bg(p::hover()))
            .child(swap(Lucide::ListMusic, if collapsed { IconName::PanelLeftOpen } else { IconName::PanelLeftClose }))
            .when(!collapsed, |d| d.child("Playlists"))
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.settings.sidebar_collapsed;
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        let nav = |id: &'static str, icon: Lucide, label: &'static str, route: Route, active: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .h(px(m.nav_height))
                .rounded_md()
                .text_size(px(m.nav_text))
                .cursor_pointer()
                .text_color(if active { p::text() } else { p::muted() })
                .when(active, |d| d.bg(p::active()))
                .hover(|d| d.bg(p::hover()).text_color(p::text()))
                .map(|d| if collapsed { d.justify_center() } else { d.px_2p5() })
                .child(Icon::new(icon).size(px(m.icon)).when(active, |i| i.text_color(p::accent())))
                .when(!collapsed, |d| d.child(label))
                .when(collapsed, |d| d.tooltip(move |window, cx| Tooltip::new(label).build(window, cx)))
                .on_click(cx.listener(move |this, _, _, cx| this.navigate(route.clone(), cx)))
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        match &self.library {
            Load::Ready(list) => {
                let by_id: HashMap<&str, &Collection> = list.iter().map(|c| (c.browse_id.as_str(), c)).collect();
                for folder in &self.settings.folders {
                    let inside: Vec<&Collection> = folder.playlists.iter().filter_map(|id| by_id.get(id.as_str()).copied()).collect();
                    rows.push(self.render_sidebar_folder(folder, inside.iter().map(|c| c.title.clone()).collect(), cx));
                    if folder.open {
                        for playlist in inside {
                            rows.push(self.render_sidebar_playlist(playlist, Some(folder.id), cx));
                        }
                    }
                }
                for playlist in list.iter() {
                    let filed = self.settings.folders.iter().any(|f| f.playlists.contains(&playlist.browse_id));
                    if !filed {
                        rows.push(self.render_sidebar_playlist(playlist, None, cx));
                    }
                }
            }
            Load::Loading => rows.push(div().px_2p5().py_2().child(logo_loader("sidebar-loader", px(18.))).into_any_element()),
            _ => {}
        }

        let this = cx.entity().downgrade();
        let new_menu = Button::new("new-in-sidebar")
            .ghost()
            .xsmall()
            .icon(IconName::Plus)
            .tooltip("Neue Playlist oder neuer Ordner")
            .dropdown_menu(move |menu, _, _| {
                let (playlist, folder) = (this.clone(), this.clone());
                menu.item(PopupMenuItem::new("Neue Playlist").icon(Icon::new(Lucide::ListPlus)).on_click(move |_, window, cx| {
                    playlist
                        .update(cx, |this, cx| {
                            this.settings.sidebar_collapsed = false;
                            this.start_new_playlist(None, window, cx)
                        })
                        .ok();
                }))
                .item(PopupMenuItem::new("Neuer Ordner").icon(Icon::new(Lucide::FolderPlus)).on_click(move |_, window, cx| {
                    folder.update(cx, |this, cx| this.start_new_folder(None, window, cx)).ok();
                }))
            });

        div()
            .flex()
            .flex_col()
            .w(px(self.sidebar_width()))
            .h_full()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_2()
                    .pt_1()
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
                    .id("sidebar-playlists-header")
                    .mt_4()
                    .mb_1()
                    .h(px(32.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .map(|d| if collapsed { d.justify_center() } else { d.pl_2().pr_2().justify_between() })
                    .child(self.render_collapse_toggle(collapsed, cx))
                    .when(!collapsed && self.signed_in, |d| d.child(new_menu))
                    // Dropped here, a playlist leaves its folder.
                    .drag_over::<DraggedPlaylist>(|style, _, _, _| style.bg(p::hover()))
                    .on_drop(cx.listener(|this, dragged: &DraggedPlaylist, _, cx| {
                        this.move_to_folder(dragged.browse_id.clone(), None, cx)
                    })),
            )
            .when(!collapsed && self.creating_playlist.is_some(), |d| {
                d.child(div().px_2().pb_1().flex_none().child(Input::new(&self.new_playlist_input).small()))
            })
            .when(!collapsed && matches!(self.editing_folder, Some(FolderEdit::New { .. })), |d| {
                d.child(div().px_2().pb_1().flex_none().child(Input::new(&self.folder_input).small()))
            })
            .child(
                div()
                    .id("sidebar-playlists")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_px()
                            .px_2()
                            .pb_2()
                            .children(rows)
                            .when(!collapsed && !self.signed_in && self.page_ready, |d| {
                                d.child(
                                    div()
                                        .px_2p5()
                                        .text_xs()
                                        .line_height(rems(1.4))
                                        .text_color(p::faint())
                                        .child("Melde dich oben rechts an, um deine Playlists zu sehen."),
                                )
                            }),
                    ),
            )
            .when(!collapsed, |d| d.children(self.render_update_line(cx)))
    }

    /// The account in the title bar: the photo with a menu when signed in, otherwise a sign-in button.
    fn render_account_button(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.signed_in {
            let this = cx.entity().downgrade();
            let page_ready = self.page_ready;
            return Button::new("title-sign-in")
                .ghost()
                .small()
                .icon(Icon::new(Lucide::CircleUserRound))
                .label("Anmelden")
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    let (sign_in, settings) = (this.clone(), this.clone());
                    menu.min_w(px(220.))
                        .item(
                            PopupMenuItem::new("Mit Google anmelden")
                                .icon(Icon::new(Lucide::LogIn))
                                .disabled(!page_ready)
                                .on_click(move |_, _, cx| {
                                    sign_in.update(cx, |this, cx| this.sign_in(cx)).ok();
                                }),
                        )
                        .separator()
                        .item(PopupMenuItem::new("Einstellungen").icon(Icon::new(Lucide::Settings)).on_click(move |_, _, cx| {
                            settings.update(cx, |this, cx| this.navigate(Route::Settings, cx)).ok();
                        }))
                })
                .into_any_element();
        }
        let account = self.account.clone().unwrap_or_default();
        let photo = match account.photo.clone() {
            Some(url) => cover(Some(url), 26., true),
            None => Icon::new(Lucide::CircleUserRound).size_4().into_any_element(),
        };
        let this = cx.entity().downgrade();
        Button::new("account")
            .ghost()
            .size(px(34.))
            .p_0()
            .rounded(px(17.))
            .child(photo)
            .tooltip(if account.name.is_empty() { "Google-Konto".to_string() } else { account.name.clone() })
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let mut menu = menu.min_w(px(220.));
                if !account.name.is_empty() {
                    menu = menu.label(account.name.clone());
                }
                if !account.handle.is_empty() {
                    menu = menu.label(account.handle.clone());
                }
                let (settings, sign_out) = (this.clone(), this.clone());
                menu.separator()
                    .item(PopupMenuItem::new("Google-Konto verwalten").icon(Icon::new(Lucide::CircleUserRound)).on_click(|_, _, cx| cx.open_url("https://myaccount.google.com")))
                    .item(PopupMenuItem::new("Einstellungen").icon(Icon::new(Lucide::Settings)).on_click(move |_, _, cx| {
                        settings.update(cx, |this, cx| this.navigate(Route::Settings, cx)).ok();
                    }))
                    .separator()
                    .item(PopupMenuItem::new("Abmelden").icon(Icon::new(Lucide::LogOut)).on_click(move |_, _, cx| {
                        sign_out.update(cx, |this, cx| this.sign_out(cx)).ok();
                    }))
            })
            .into_any_element()
    }

    /// The window's own title bar: brand, back, search, settings and the window buttons.
    fn render_title_bar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.search_input.read(cx).focus_handle(cx).is_focused(window);
        let empty_query = self.search_input.read(cx).value().is_empty();
        let suggestions = (self.show_suggestions && !self.suggestions.is_empty()).then(|| {
            deferred(
                div()
                    .id("suggestions")
                    .absolute()
                    .top(px(42.))
                    .left_0()
                    .w_full()
                    .p_1()
                    .bg(p::raised())
                    .border_1()
                    .border_color(p::border_strong())
                    .rounded_lg()
                    .shadow_lg()
                    .children(self.suggestions.iter().enumerate().map(|(ix, text)| {
                        let value = text.clone();
                        div()
                            .id(("suggestion", ix))
                            .flex()
                            .items_center()
                            .gap_3()
                            .h(px(34.))
                            .px_2p5()
                            .rounded_md()
                            .text_sm()
                            .text_color(p::text())
                            .cursor_pointer()
                            .hover(|d| d.bg(p::hover()))
                            .child(Icon::new(IconName::Search).size_3p5().text_color(p::faint()))
                            .child(div().flex_1().min_w_0().truncate().child(text.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| this.pick_suggestion(value.clone(), window, cx)))
                    }))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.show_suggestions = false;
                        cx.notify();
                    })),
            )
            .with_priority(1)
        });

        let search = div()
            .relative()
            .w_full()
            .child(
                div()
                    .id("search-box")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(36.))
                    .pl_3()
                    .pr_1p5()
                    .rounded_lg()
                    .bg(if focused { p::bg() } else { p::raised() })
                    .border_1()
                    .border_color(if focused { p::border_strong() } else { p::border() })
                    .cursor_text()
                    .child(Icon::new(IconName::Search).size_4().text_color(if focused { p::muted() } else { p::faint() }))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.search_input).appearance(false).cleanable(true)))
                    .when(empty_query && !focused, |d| d.child(kbd("Ctrl K")))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.search_input.update(cx, |state, cx| state.focus(window, cx));
                    })),
            )
            .children(suggestions);

        let maximized = window.is_maximized();
        let control = |id: &'static str, icon: Lucide, area: WindowControlArea| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(46.))
                .h_full()
                .text_color(p::muted())
                .hover(move |d| if close { d.bg(p::close_hover()).text_color(rgb(0xffffff)) } else { d.bg(p::hover()).text_color(p::text()) })
                .window_control_area(area)
                .when(!cfg!(target_os = "windows"), |d| {
                    d.on_click(move |_, window, _| match area {
                        WindowControlArea::Min => window.minimize_window(),
                        WindowControlArea::Max => window.zoom_window(),
                        WindowControlArea::Close => window.remove_window(),
                        WindowControlArea::Drag => {}
                    })
                })
                .child(Icon::new(icon).size_3p5())
        };
        let macos = cfg!(target_os = "macos");

        // Left and right take equal room, so the search sits in the middle of the window.
        div()
            .id("title-bar")
            .flex()
            .flex_none()
            .items_center()
            .h(px(TITLE_BAR_HEIGHT))
            .window_control_area(WindowControlArea::Drag)
            // Each clickable group blocks the drag area under it: on Windows a click on any
            // part of a drag area would otherwise go to the system and move the window.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .pl(px(if macos { 80. } else { 8. }))
                    .child(
                        div()
                            .id("title-nav")
                            .occlude()
                            .flex()
                            .items_center()
                            .gap_0p5()
                    .child(
                        Button::new("back")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .tooltip("Zurück (Alt+←)")
                            .disabled(self.back_stack.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.go_back(cx))),
                    )
                    .child(
                        Button::new("forward")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowRight)
                            .tooltip("Vorwärts (Alt+→)")
                            .disabled(self.forward_stack.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.go_forward(cx))),
                    )),
            )
            .child(div().id("title-search").occlude().w(px(520.)).min_w(px(240.)).flex_shrink(1.).mx_3().child(search))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .justify_end()
                    .child(
                        div()
                            .id("title-account")
                            .occlude()
                            .flex()
                            .items_center()
                            .mr_2()
                            .child(self.render_account_button(cx)),
                    )
                    .when(!macos, |d| {
                        // Occluded like the other groups: GPUI reports the first window-control
                        // area under the pointer, and the title bar's drag area comes first.
                        d.child(
                            div()
                                .id("window-controls")
                                .occlude()
                                .flex()
                                .h_full()
                                .child(control("window-min", Lucide::Minus, WindowControlArea::Min))
                                .child(control(
                                    "window-max",
                                    if maximized { Lucide::Copy } else { Lucide::Square },
                                    WindowControlArea::Max,
                                ))
                                .child(control("window-close", Lucide::X, WindowControlArea::Close)),
                        )
                    }),
            )
    }

    /// Whether the open page is still waiting for its data.
    fn page_loading(&self) -> bool {
        fn waiting<T>(load: &Load<T>) -> bool {
            matches!(load, Load::Idle | Load::Loading)
        }
        match &self.route {
            Route::Home => waiting(&self.home),
            Route::Explore => waiting(&self.explore),
            Route::Search(_) => waiting(&self.search),
            Route::Library => self.signed_in && waiting(&self.library),
            Route::Collection(_) => waiting(&self.collection),
            Route::Settings | Route::Shelf(_) => false,
        }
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
                    .child(logo_loader("connect-loader", px(56.)))
                    .child(div().text_sm().text_color(p::muted()).child("Verbinde mit YouTube Music …")),
            );
        }
        if let (Route::Collection(_), Load::Ready(_)) = (&self.route, &self.collection) {
            return self.render_collection_list(cx);
        }
        // While the page's data loads, the loader sits in the middle of the content.
        if self.page_loading() {
            return centered(logo_loader("page-loader", px(44.)));
        }
        let body = match &self.route {
            Route::Home => self.render_home(cx),
            Route::Explore => self.render_explore(cx),
            Route::Search(query) => self.render_search(query, cx),
            Route::Library => self.render_library(cx),
            Route::Settings => self.render_settings(cx),
            Route::Shelf(shelf) => self.render_shelf_page(shelf, cx),
            Route::Collection(_) => match &self.collection {
                Load::Failed(err) => error_view(err),
                _ => loading(),
            },
        };
        div()
            .id("content")
            .size_full()
            .overflow_y_scrollbar()
            .child(div().px_8().pt_7().pb_10().child(body))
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
                .gap_10()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(heading(if self.signed_in { "Für dich" } else { "Entdecken" }))
                        .child(
                            Button::new("refresh-home")
                                .ghost()
                                .small()
                                .icon(Icon::new(Lucide::RefreshCw))
                                .label("Aktualisieren")
                                .tooltip("Neue Vorschläge laden")
                                .on_click(cx.listener(|this, _, _, cx| this.load_home(cx))),
                        ),
                )
                .children(shelves.iter().enumerate().map(|(ix, shelf)| self.render_shelf(ix, shelf, cx)))
                .into_any_element(),
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let account = if self.signed_in {
            settings_row(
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
            settings_row(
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

        let playback = settings_card(
            "Wiedergabe",
            vec![settings_row(
                "Letzte Sitzung fortsetzen",
                "Beim Start mit derselben Warteschlange an derselben Stelle weitermachen.",
                Switch::new("resume-switch")
                    .checked(self.settings.resume_session)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_resume_session(*checked, cx)))
                    .into_any_element(),
            )],
        );

        let integrations = settings_card(
            "Anzeige außerhalb der App",
            vec![
                settings_row(
                    "Discord-Status",
                    "Zeigt in deinem Discord-Profil, welcher Song gerade läuft. Pausiert ist er weg.",
                    Switch::new("discord-switch")
                        .checked(self.settings.discord)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_discord(*checked, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    "Windows-Mediensteuerung",
                    "Song und Cover im Medien-Overlay von Windows, Medientasten der Tastatur.",
                    Switch::new("media-switch")
                        .checked(self.settings.system_media)
                        .on_click(cx.listener(|this, checked: &bool, window, cx| this.set_system_media(*checked, window, cx)))
                        .into_any_element(),
                ),
            ],
        );

        let section = self.settings_section;
        let cards: Vec<AnyElement> = match section {
            SettingsSection::General => vec![settings_card("Konto", vec![account]), playback],
            SettingsSection::Look => vec![self.render_theme_card(cx), self.render_look_card(cx)],
            SettingsSection::Integrations => vec![integrations],
            SettingsSection::Mods => vec![
                self.render_mods_card(cx),
                self.render_system_card(self.settings.always_on_top, cx),
                self.render_downloads_card(cx),
            ],
            SettingsSection::Version => vec![self.render_update_card(cx)],
        };
        let nav = div().flex().flex_col().gap_0p5().w(px(200.)).flex_none().children(SettingsSection::ALL.into_iter().map(|s| {
            let active = s == section;
            div()
                .id(SharedString::from(format!("settings-section-{}", s.title())))
                .flex()
                .items_center()
                .gap_2p5()
                .h(px(36.))
                .px_3()
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p::text() } else { p::muted() })
                .when(active, |d| d.bg(p::active()))
                .hover(|d| d.bg(p::hover()).text_color(p::text()))
                .child(Icon::new(s.icon()).size_4().when(active, |i| i.text_color(p::accent())))
                .child(s.title())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_section = s;
                    cx.notify();
                }))
        }));
        div()
            .flex()
            .gap_10()
            .w_full()
            .max_w(px(980.))
            .mx_auto()
            .child(div().flex().flex_col().gap_4().child(heading("Einstellungen")).child(nav))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_4()
                    // Lines the first card up with the section list.
                    .pt(px(52.))
                    .children(cards),
            )
            .into_any_element()
    }

    /// The color themes as small pictures of the app, as T3 Code shows its themes. The
    /// pictures are laid out in fractions of their size, so they shrink without spilling.
    fn render_theme_card(&self, cx: &mut Context<Self>) -> AnyElement {
        // Room for the cards: the content minus the section list, gaps and padding.
        let room = self.content_width.get() - 64. - 200. - 40. - 32.;
        let columns = ((room + 12.) / (190. + 12.)).floor().clamp(2., 4.) as u16;
        let cards = p::THEMES.iter().enumerate().map(|(ix, theme)| {
            let selected = self.settings.theme == ix;
            let accent = rgb(theme.accent);
            let line = if theme.light { rgba(0x0000001a) } else { rgba(0xffffff1c) };
            let at = |left: f32, top: f32, width: f32, height: f32| {
                div().absolute().left(relative(left)).top(relative(top)).w(relative(width)).h(relative(height))
            };
            let wireframe = div()
                .relative()
                .w_full()
                .h(px(92.))
                .overflow_hidden()
                .rounded_t(px(9.))
                .bg(rgb(theme.frame))
                // sidebar entries, the first one active
                .children((0..4).map(|row| {
                    at(0.045, 0.12 + row as f32 * 0.15, if row == 0 { 0.16 } else { 0.12 }, 0.08)
                        .rounded(px(2.))
                        .bg(if row == 0 { accent } else { line })
                        .when(row == 0, |d| d.opacity(0.8))
                }))
                // content card with a heading and three covers
                .child(
                    at(0.25, 0.08, 0.71, 0.62)
                        .rounded(px(4.))
                        .bg(rgb(theme.bg))
                        .border_1()
                        .border_color(rgb(theme.border))
                        .child(at(0.06, 0.13, 0.32, 0.1).rounded(px(2.)).bg(rgb(theme.text)).opacity(0.85))
                        .children((0..3).map(|tile| at(0.06 + tile as f32 * 0.31, 0.36, 0.26, 0.48).rounded(px(3.)).bg(rgb(theme.raised)))),
                )
                // the player dock with the accent play button
                .child(
                    at(0.25, 0.76, 0.71, 0.17)
                        .rounded(px(3.))
                        .bg(rgb(theme.raised))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(7.)).rounded_full().bg(accent)),
                );
            div()
                .id(SharedString::from(format!("theme-{}", theme.name)))
                .flex()
                .flex_col()
                .min_w_0()
                .rounded(px(11.))
                .overflow_hidden()
                .cursor_pointer()
                .border_2()
                .border_color(if selected { accent } else { p::wash(0x14) })
                .bg(rgb(theme.panel))
                .hover(move |d| if selected { d } else { d.border_color(p::wash(0x30)) })
                .child(wireframe)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_2p5()
                        .h(px(34.))
                        .child(div().text_sm().truncate().text_color(rgb(theme.text)).child(theme.name))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .flex_none()
                                .text_xs()
                                .text_color(rgb(theme.muted))
                                .child(if theme.light { "Hell" } else { "Dunkel" })
                                .when(selected, |d| d.child(Icon::new(IconName::Check).size_3p5().text_color(accent))),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.set_theme(ix, cx)))
        });
        div()
            .flex()
            .flex_col()
            .rounded_xl()
            .bg(p::wash(0x08))
            .border_1()
            .border_color(p::glass_border())
            .child(div().px_5().pt_4().pb_1().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child("Theme"))
            .child(div().px_5().pb_3().text_xs().text_color(p::muted()).child("Farben und Akzent der App, hell oder dunkel."))
            .child(div().grid().grid_cols(columns).gap_3().px_4().pb_4().children(cards))
            .into_any_element()
    }

    fn set_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        self.settings.theme = index;
        self.settings.save();
        p::set_theme(index);
        apply_accent(cx);
        // The window's own surfaces follow too.
        cx.refresh_windows();
        cx.notify();
    }

    fn render_mods_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let switch = |id: &'static str, on: bool, set: fn(&mut Settings, bool)| {
            Switch::new(id)
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(&mut this.settings, *checked);
                    this.mods_changed(cx);
                }))
                .into_any_element()
        };
        settings_card(
            "Mods",
            vec![
                settings_row(
                    "Werbeblocker",
                    "Entfernt Werbung aus dem Player, was durchkommt wird übersprungen. Wirkt nach einem Neustart.",
                    switch("mod-adblock", self.settings.adblock, |s, on| s.adblock = on),
                ),
                settings_row(
                    "Autoplay",
                    "Spielt nach dem Ende der Warteschlange ähnliche Songs weiter.",
                    switch("mod-autoplay", self.settings.autoplay, |s, on| s.autoplay = on),
                ),
                settings_row(
                    "Synchronisierte Songtexte",
                    "Zeilen mit Zeitstempeln von LRCLIB, die beim Hören mitlaufen.",
                    switch("mod-synced", self.settings.synced_lyrics, |s, on| s.synced_lyrics = on),
                ),
                settings_row(
                    "Taskleisten-Steuerung",
                    "Zurück, Play/Pause und Weiter in der Vorschau der Taskleiste.",
                    switch("mod-taskbar", self.settings.taskbar_buttons, |s, on| s.taskbar_buttons = on),
                ),
            ],
        )
    }

    fn render_downloads_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_ytdlp = download::find_ytdlp().is_some();
        let mut rows = vec![settings_row(
            "Speicherort",
            if has_ytdlp {
                "MP3 mit Titel, Künstler, Album und Cover, über yt-dlp."
            } else {
                "yt-dlp fehlt. Installieren mit: winget install yt-dlp"
            },
            Button::new("open-downloads")
                .small()
                .ghost()
                .icon(IconName::FolderOpen)
                .label("Ordner öffnen")
                .on_click(cx.listener(|this, _, _, cx| this.open_download_dir(cx)))
                .into_any_element(),
        )];
        for (ix, job) in self.downloads.jobs.iter().enumerate().rev().take(8) {
            let status = match job.status() {
                download::Status::Waiting => "wartet".to_string(),
                download::Status::Running(fraction) => format!("{:.0} %", fraction * 100.),
                download::Status::Done(_) => "fertig".to_string(),
                download::Status::Failed(err) => format!("fehlgeschlagen: {err}"),
            };
            rows.push(
                div()
                    .id(("download-row", ix))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .px_5()
                    .py_2()
                    .border_t_1()
                    .border_color(p::border())
                    .child(div().min_w_0().text_sm().truncate().text_color(p::text()).child(job.track.title.clone()))
                    .child(div().flex_none().font_family(p::MONO).text_xs().text_color(p::muted()).child(status))
                    .into_any_element(),
            );
        }
        settings_card("Downloads", rows)
    }

    /// Sidebar size and the glass backdrop.
    fn render_look_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let sizes = div().flex().items_center().gap_1().p_0p5().rounded_lg().bg(p::raised()).children(
            SidebarSize::ALL.into_iter().map(|size| {
                let selected = self.settings.sidebar_size == size;
                div()
                    .id(SharedString::from(format!("sidebar-size-{}", size.name())))
                    .px_3()
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .text_color(if selected { p::text() } else { p::muted() })
                    .when(selected, |d| d.bg(p::active()))
                    .hover(|d| d.text_color(p::text()))
                    .child(size.name())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.settings.sidebar_size = size;
                        this.settings.save();
                        cx.notify();
                    }))
            }),
        );
        settings_card(
            "Ansicht",
            vec![
                settings_row("Seitenleiste", "Größe der Einträge, Cover und Schrift links.", sizes.into_any_element()),
                settings_row(
                    "Glas und Cover-Hintergrund",
                    "Das Cover des laufenden Songs schimmert verschwommen durch die Fläche und wandert langsam.",
                    Switch::new("ambient-switch")
                        .checked(self.settings.ambient)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.settings.ambient = *checked;
                            this.settings.save();
                            p::set_glass(*checked);
                            this.ensure_backdrop(cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ],
        )
    }

    /// The installed version and updates from the GitHub releases, as in Ode and DevBench.
    fn render_update_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = updater::current_version().to_string();
        let found = match &self.update {
            UpdateState::Available(r) | UpdateState::Installing(r) | UpdateState::Ready(r) => Some(r.clone()),
            _ => None,
        };
        let (dot, detail) = if self.update_checking {
            (p::faint(), "Suche nach neuen Versionen …".to_string())
        } else if let Some(release) = &found {
            (p::accent(), format!("Version {} ist verfügbar", release.version))
        } else if let UpdateState::Failed(_) = &self.update {
            (p::accent(), "Die Installation hat nicht geklappt".to_string())
        } else if let Some(at) = self.update_checked_at {
            (p::good(), format!("Aktuell · geprüft {}", since(at)))
        } else {
            (p::faint(), "Noch nicht geprüft".to_string())
        };
        let busy = self.update_checking || matches!(self.update, UpdateState::Installing(_));

        let status = div()
            .flex()
            .items_center()
            .gap_3()
            .px_5()
            .py_3p5()
            .border_t_1()
            .border_color(p::border())
            .child(div().size(px(7.)).flex_none().rounded_full().bg(dot))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .text_sm()
                            .text_color(p::text())
                            .child("YTM")
                            .child(div().font_family(p::MONO).text_xs().text_color(p::muted()).child(current)),
                    )
                    .child(div().text_xs().text_color(p::muted()).child(detail)),
            )
            .child(
                Button::new("check-updates")
                    .small()
                    .ghost()
                    .map(|b| if self.update_checking { b.loading(true) } else { b.icon(Icon::new(Lucide::RefreshCw)) })
                    .label("Nach Updates suchen")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.watch_for_updates(true, cx))),
            );

        let release_box = found.map(|release| {
            let points = updater::changes(release.notes.as_deref());
            let shown = points.len().min(8);
            let more = points.len() - shown;
            let page_url = release.page_url.clone();
            let action: AnyElement = match &self.update {
                UpdateState::Installing(_) => {
                    let fraction = self.update_progress.as_ref().and_then(|p| p.fraction());
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_xs()
                                .text_color(p::muted())
                                .child("Wird heruntergeladen …")
                                .child(
                                    div()
                                        .font_family(p::MONO)
                                        .child(fraction.map(|f| format!("{} %", (f * 100.).round())).unwrap_or_default()),
                                ),
                        )
                        .child(
                            div()
                                .h(px(4.))
                                .w_full()
                                .rounded_full()
                                .overflow_hidden()
                                .bg(p::track())
                                .child(div().h_full().rounded_full().bg(p::accent()).w(relative(fraction.unwrap_or(0.05)))),
                        )
                        .into_any_element()
                }
                UpdateState::Ready(_) => div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("restart-update")
                            .small()
                            .primary()
                            .icon(Icon::new(Lucide::RefreshCw))
                            .label("Jetzt neu starten")
                            .on_click(cx.listener(|this, _, _, cx| this.restart_after_update(cx))),
                    )
                    .child(div().text_xs().text_color(p::muted()).child("Installiert, wirkt nach dem Neustart."))
                    .into_any_element(),
                _ => div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("install-update")
                            .small()
                            .primary()
                            .icon(Icon::new(Lucide::Download))
                            .label("Herunterladen und installieren")
                            .on_click(cx.listener(|this, _, _, cx| this.install_update(cx))),
                    )
                    .child(
                        Button::new("release-page")
                            .small()
                            .ghost()
                            .icon(Icon::new(Lucide::ExternalLink))
                            .label("Auf GitHub")
                            .on_click(move |_, _, cx| cx.open_url(&page_url)),
                    )
                    .into_any_element(),
            };
            div()
                .mx_5()
                .mb_4()
                .p_4()
                .rounded_lg()
                .bg(p::accent_soft())
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Version {}", release.version)))
                        .children(release.date.as_deref().map(|d| div().text_xs().text_color(p::muted()).child(format!("vom {}", german_date(d))))),
                )
                .when(!points.is_empty(), |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(points.into_iter().take(shown).map(|point| {
                                div()
                                    .flex()
                                    .gap_2()
                                    .text_xs()
                                    .line_height(rems(1.35))
                                    .text_color(p::text())
                                    .child(div().flex_none().text_color(p::accent()).child("–"))
                                    .child(div().flex_1().min_w_0().child(point))
                            }))
                            .when(more > 0, |d| d.child(div().pl_4().text_xs().text_color(p::muted()).child(format!("und {more} weitere"))))
                    )
                })
                .child(action)
        });

        let failed = match &self.update {
            UpdateState::Failed(err) => Some(err.clone()),
            _ => self.update_error.clone(),
        };

        settings_card(
            "Version",
            vec![
                status.into_any_element(),
                div()
                    .flex()
                    .flex_col()
                    .children(release_box)
                    .children(failed.map(|err| {
                        div().mx_5().mb_4().text_xs().text_color(p::accent()).child(err)
                    }))
                    .into_any_element(),
                settings_row(
                    "Automatisch nach Updates suchen",
                    "Beim Start und dann alle sechs Stunden.",
                    Switch::new("update-switch")
                        .checked(self.settings.auto_update)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_auto_update(*checked, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    "Alle Versionen",
                    "Frühere Versionen und ihre Änderungen auf GitHub.",
                    Button::new("all-releases")
                        .small()
                        .ghost()
                        .icon(Icon::new(Lucide::Github))
                        .label("Releases")
                        .on_click(|_, _, cx| cx.open_url(updater::RELEASES_PAGE))
                        .into_any_element(),
                ),
            ],
        )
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

    /// The tiles of a shelf; songs play as one list, the rest open their page.
    fn shelf_tiles(&self, key: usize, items: &[ShelfItem], cover_size: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tracks: Rc<Vec<Track>> = Rc::new(
            items
                .iter()
                .filter_map(|i| match i {
                    ShelfItem::Track(t) => Some(t.clone()),
                    _ => None,
                })
                .collect(),
        );
        let mut track_ix = 0;
        items
            .iter()
            .enumerate()
            .map(|(ix, item)| match item {
                ShelfItem::Track(track) => {
                    let index = track_ix;
                    track_ix += 1;
                    let tracks = tracks.clone();
                    let is_current = self.current().is_some_and(|t| t.video_id == track.video_id);
                    sized_tile(
                        ElementId::NamedInteger(format!("shelf-{key}").into(), ix as u64),
                        track.thumbnail.clone(),
                        track.title.clone(),
                        track.artists.clone(),
                        TileKind::Song,
                        is_current,
                        cover_size,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let track = tracks[index].clone();
                        if tracks.len() > 1 {
                            this.play_list(tracks.clone(), index, None, cx);
                        } else {
                            this.play_radio(track, cx);
                        }
                    }))
                    .context_menu({
                        let menu = self.track_menu(track, None, cx);
                        move |m, window, cx| menu(m, window, cx)
                    })
                    .into_any_element()
                }
                ShelfItem::Collection(collection) => {
                    let target = collection.clone();
                    sized_tile(
                        ElementId::NamedInteger(format!("shelf-{key}").into(), ix as u64),
                        collection.thumbnail.clone(),
                        collection.title.clone(),
                        collection.subtitle.clone(),
                        TileKind::of(&collection.kind),
                        false,
                        cover_size,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                    .into_any_element()
                }
            })
            .collect()
    }

    fn render_shelf(&self, shelf_ix: usize, shelf: &Shelf, cx: &mut Context<Self>) -> AnyElement {
        let tracks = shelf_tracks(&shelf.items);
        let only = shelf_kind(&shelf.items);
        let handle = self.shelf_scroll(shelf_ix);
        let (can_back, can_forward) = self.shelf_can_page(shelf_ix);

        let width = self.shelf_widths.borrow().get(&shelf_ix).copied().unwrap_or(0.);
        let song_grid = only == Some(TileKind::Song) && tracks.len() >= 6;
        let step = if song_grid { song_column_width(width) } else { fitted_cover(width) + TILE_PADDING } + SHELF_GAP;
        self.keep_shelf_aligned(shelf_ix, step);
        let body = if song_grid {
            self.render_song_grid(shelf_ix, tracks, width, cx)
        } else {
            div()
                .id(ElementId::NamedInteger("shelf-scroll".into(), shelf_ix as u64))
                .track_scroll(&handle)
                .flex()
                .gap(px(SHELF_GAP))
                .overflow_x_scroll()
                .pb_2()
                .children(self.shelf_tiles(shelf_ix, &shelf.items, fitted_cover(width), cx))
                // Scrolled by hand, the arrows follow.
                .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                .into_any_element()
        };
        // Measures the carousel; when its width changes, the next frame fits the tiles to it.
        let widths = self.shelf_widths.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = bounds.size.width.as_f32();
                let known = widths.borrow_mut().insert(shelf_ix, measured);
                if known.is_none_or(|w| (w - measured).abs() > 0.5) {
                    // A refresh while drawing is dropped, so it waits for the next frame.
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let body = div().relative().child(measure).child(body);
        let whole = Rc::new(shelf.clone());

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .items_baseline()
                            .gap_3()
                            .child(
                                div()
                                    .truncate()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p::text())
                                    .child(shelf.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(ElementId::NamedInteger("shelf-all".into(), shelf_ix as u64))
                            .flex_none()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(p::muted())
                            .cursor_pointer()
                            .hover(|d| d.text_color(p::text()).bg(p::hover()))
                            .child("Alle anzeigen")
                            .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Shelf(whole.clone()), cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap_0p5()
                            .child(
                                Button::new(("shelf-back", shelf_ix))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronLeft)
                                    .tooltip("Zurückblättern")
                                    .disabled(!can_back)
                                    .on_click(cx.listener(move |this, _, _, cx| this.page_shelf(shelf_ix, false, cx))),
                            )
                            .child(
                                Button::new(("shelf-forward", shelf_ix))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronRight)
                                    .tooltip("Weiterblättern")
                                    .disabled(!can_forward)
                                    .on_click(cx.listener(move |this, _, _, cx| this.page_shelf(shelf_ix, true, cx))),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    /// Songs as compact rows, four to a column, so they read as songs and not as albums.
    fn render_song_grid(&self, shelf_ix: usize, tracks: Rc<Vec<Track>>, width: f32, cx: &mut Context<Self>) -> AnyElement {
        const ROWS: usize = 4;
        let columns = tracks.len().div_ceil(ROWS);
        let column_width = song_column_width(width);
        div()
            .id(ElementId::NamedInteger("song-grid".into(), shelf_ix as u64))
            .track_scroll(&self.shelf_scroll(shelf_ix))
            .flex()
            .gap(px(SHELF_GAP))
            .overflow_x_scroll()
            .pb_2()
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .children((0..columns).map(|column| {
                let start = column * ROWS;
                let end = (start + ROWS).min(tracks.len());
                div()
                    .flex()
                    .flex_col()
                    .w(px(column_width))
                    .flex_none()
                    .children((start..end).map(|ix| self.render_song_cell(shelf_ix, &tracks, ix, cx)))
            }))
            .into_any_element()
    }

    /// A whole shelf, from its "Alle anzeigen": everything on it as a grid.
    fn render_shelf_page(&self, shelf: &Shelf, cx: &mut Context<Self>) -> AnyElement {
        const KEY: usize = 9000;
        let items = match &self.shelf_page {
            Load::Ready(items) => items.clone(),
            Load::Failed(err) => return error_view(err),
            _ => return loading(),
        };
        let only = shelf_kind(&items);
        let tracks = shelf_tracks(&items);
        let grid = if only == Some(TileKind::Song) {
            div()
                .flex()
                .flex_wrap()
                .gap_x_2()
                .children((0..tracks.len()).map(|ix| div().w(px(320.)).child(self.render_song_cell(KEY, &tracks, ix, cx))))
                .into_any_element()
        } else {
            div().flex().flex_wrap().gap_2().children(self.shelf_tiles(KEY, &items, TILE_COVER, cx)).into_any_element()
        };
        let way_back = self.back_stack.last().map(|origin| {
            div()
                .id("shelf-page-back")
                .flex()
                .items_center()
                .gap_1()
                .w_auto()
                .self_start()
                .text_sm()
                .text_color(p::muted())
                .cursor_pointer()
                .hover(|d| d.text_color(p::text()))
                .child(Icon::new(IconName::ChevronLeft).size_4())
                .child(origin.label())
                .on_click(cx.listener(|this, _, _, cx| this.go_back(cx)))
        });
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(
                div().flex().flex_col().gap_2().children(way_back).child(
                    // Centred, not on the baseline: GPUI does not line up baselines of nested text.
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(heading(shelf.title.clone()))
                        .child(div().text_sm().text_color(p::muted()).child(format!("{} Einträge", items.len()))),
                ),
            )
            .child(grid)
            .into_any_element()
    }

    fn render_song_cell(&self, shelf_ix: usize, tracks: &Rc<Vec<Track>>, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let track = &tracks[ix];
        let is_current = self.current().is_some_and(|t| t.video_id == track.video_id);
        let menu = self.track_menu(track, None, cx);
        let list = tracks.clone();
        div()
            .id(ElementId::NamedInteger(format!("song-cell-{shelf_ix}").into(), ix as u64))
            .group("song-cell")
            .flex()
            .items_center()
            .gap_3()
            .p_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(is_current, |d| d.bg(p::active()))
            .hover(|d| d.bg(p::hover()))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(cover(track.thumbnail.clone(), 46., false))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded(px(5.))
                            .bg(rgba(0x000000a0))
                            .flex()
                            .items_center()
                            .justify_center()
                            // The playing song keeps its mark; the others show play on hover.
                            .when(!is_current, |d| d.invisible().group_hover("song-cell", |d| d.visible()))
                            .child(if is_current {
                                playing_bars(!self.player.paused, 16.).into_any_element()
                            } else {
                                Icon::new(IconName::Play).size_4().text_color(rgb(0xffffff)).into_any_element()
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .text_color(if is_current { p::accent() } else { p::text() })
                            .child(track.title.clone()),
                    )
                    .child(div().text_xs().truncate().text_color(p::muted()).child(track.artists.clone())),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.play_list(list.clone(), ix, None, cx)))
            .context_menu(move |m, window, cx| menu(m, window, cx))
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
                                        TileKind::of(&c.kind),
                                        false,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                                })),
                        )
                    })
                    .child(section_label("Songs"))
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
            Load::Ready(list) => {
                // As many equal columns as fit; tiles grow to fill them, so the grid starts
                // flush left and ends flush right.
                let width = self.content_width.get() - 64.;
                let tile_width = fit_whole(width, TILE_COVER + TILE_PADDING).unwrap_or(TILE_COVER + TILE_PADDING);
                let columns = ((width + SHELF_GAP) / (tile_width + SHELF_GAP)).round().max(1.) as u16;
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(heading("Bibliothek"))
                    .child(div().grid().grid_cols(columns).gap(px(SHELF_GAP)).children(list.iter().enumerate().map(|(ix, c)| {
                        let target = c.clone();
                        sized_tile(
                            ElementId::NamedInteger("library-tile".into(), ix as u64),
                            c.thumbnail.clone(),
                            c.title.clone(),
                            c.subtitle.clone(),
                            TileKind::Playlist,
                            false,
                            tile_width - TILE_PADDING,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                    })))
                    .into_any_element()
            }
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
                        CollectionKind::Album => "Album",
                        CollectionKind::Artist => "Künstler",
                        CollectionKind::Playlist => "Playlist",
                        CollectionKind::Other => "Liste",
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
                            .child({
                                let tracks = list.tracks.clone();
                                Button::new("download-all")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Download))
                                    .label("Herunterladen")
                                    .disabled(page.tracks.is_empty())
                                    .on_click(cx.listener(move |this, _, _, cx| this.download((*tracks).clone(), cx)))
                            })
                            .child({
                                let url = collection.share_url();
                                Button::new("share-collection")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Link))
                                    .tooltip("Link kopieren")
                                    .on_click(cx.listener(move |this, _, _, cx| this.copy_link(url.clone(), cx)))
                            })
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
        // The rating is only known for the song that plays.
        let rating = self.like.filter(|_| self.current().is_some_and(|t| t.video_id == track.video_id));
        let track = track.clone();
        Rc::new(move |menu, window, cx| {
            let item = |label: &'static str, icon: Lucide, action: Rc<dyn Fn(&mut YtmApp, &mut Window, &mut Context<YtmApp>)>| {
                let this = this.clone();
                PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| {
                    let action = action.clone();
                    this.update(cx, |this, cx| action(this, window, cx)).ok();
                })
            };
            let t = track.clone();
            let mut menu = menu.item(item("Als Nächstes spielen", Lucide::ListEnd, Rc::new(move |this, _, cx| this.add_to_queue(t.clone(), cx))));
            let t = track.clone();
            menu = menu.item(item("Song-Radio starten", Lucide::Radio, Rc::new(move |this, _, cx| this.play_radio(t.clone(), cx))));
            let t = track.clone();
            menu = menu.item(item("Herunterladen", Lucide::Download, Rc::new(move |this, _, cx| this.download(vec![t.clone()], cx))));
            if signed_in {
                let (t, status) = (track.clone(), rating);
                menu = menu.separator().item(item(
                    if status == Some(LikeStatus::Like) { "Like entfernen" } else { "Liken" },
                    Lucide::ThumbsUp,
                    Rc::new(move |this, _, cx| {
                        let next = if status == Some(LikeStatus::Like) { LikeStatus::Indifferent } else { LikeStatus::Like };
                        this.rate(t.clone(), next, cx)
                    }),
                ));
                let t = track.clone();
                menu = menu.item(item(
                    if status == Some(LikeStatus::Dislike) { "Dislike entfernen" } else { "Gefällt mir nicht" },
                    Lucide::ThumbsDown,
                    Rc::new(move |this, _, cx| {
                        let next = if status == Some(LikeStatus::Dislike) { LikeStatus::Indifferent } else { LikeStatus::Dislike };
                        this.rate(t.clone(), next, cx)
                    }),
                ));
            }
            let url = track.share_url();
            menu = menu.item(item("Link kopieren", Lucide::Link, Rc::new(move |this, _, cx| this.copy_link(url.clone(), cx))));
            if let Some(artist) = track.artist_page() {
                menu = menu.separator().item(item(
                    "Zum Künstler",
                    Lucide::CircleUserRound,
                    Rc::new(move |this, _, cx| this.navigate(Route::Collection(artist.clone()), cx)),
                ));
            }
            if let Some(album) = track.album_page() {
                menu = menu.item(item("Zum Album", Lucide::Disc3, Rc::new(move |this, _, cx| this.navigate(Route::Collection(album.clone()), cx))));
            }
            if signed_in {
                let playlists = playlists.clone();
                let this = this.clone();
                let track = track.clone();
                menu = menu.separator().submenu_with_icon(Some(Icon::new(Lucide::ListPlus)), "Zu Playlist hinzufügen", window, cx, move |mut sub, _, _| {
                    let new_this = this.clone();
                    let new_track = track.clone();
                    sub = sub.item(PopupMenuItem::new("Neue Playlist …").icon(Icon::new(Lucide::Plus)).on_click(move |_, window, cx| {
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
                    Lucide::Trash,
                    Rc::new(move |this, _, cx| this.remove_from_playlist(playlist_id.clone(), t.clone(), cx)),
                ));
            }
            menu
        })
    }

    /// The artists of a song, each one hoverable and clickable on its own ("A, B, C").
    /// `key` must be unique among the rows shown together.
    fn render_artist_links(&self, key: &str, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let pages = track.artist_pages();
        let count = pages.len();
        let mut row = div().flex().items_center().min_w_0().overflow_hidden().whitespace_nowrap().text_xs().text_color(p::muted());
        for (ix, (name, page)) in pages.into_iter().enumerate() {
            let last = ix + 1 == count;
            let label = div().when(last, |d| d.min_w_0().truncate()).when(!last, |d| d.flex_none()).child(name);
            row = row.child(match page {
                Some(page) => div()
                    .id(SharedString::from(format!("artist-{key}-{ix}")))
                    .when(last, |d| d.min_w_0().overflow_hidden())
                    .when(!last, |d| d.flex_none())
                    .cursor_pointer()
                    .hover(|d| d.text_color(p::text()).underline())
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.navigate(Route::Collection(page.clone()), cx);
                    }))
                    .into_any_element(),
                None => label.into_any_element(),
            });
            if !last {
                row = row.child(div().flex_none().child(",\u{a0}"));
            }
        }
        row.into_any_element()
    }

    fn render_track_row(&self, list: &TrackList, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(track) = list.tracks.get(ix) else { return div().into_any_element() };
        let is_current = self.current().map(|t| t.video_id.as_str()) == Some(track.video_id.as_str());
        let menu = self.track_menu(track, list.playlist_id.clone().filter(|_| list.editable), cx);
        let id = list.id;
        let tracks = list.tracks.clone();
        let source = list.playlist_id.clone();

        let artist_link = Some(self.render_artist_links(&format!("{id}-{ix}"), track, cx));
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
                    .map(|d| {
                        if is_current {
                            d.child(playing_bars(!self.player.paused, 14.))
                        } else {
                            d.child(format!("{:02}", ix + 1))
                        }
                    }),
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

    /// One queue entry. Songs already played are dimmed; the current one is marked.
    fn render_queue_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(track) = self.queue.get(ix) else { return div().into_any_element() };
        let current = self.queue_index;
        let is_current = Some(ix) == current;
        let played = current.is_some_and(|c| ix < c);
        div()
            .id(("queue-item", ix))
            .group("queue-row")
            .flex()
            .items_center()
            .gap_3()
            .h(px(QUEUE_ROW_HEIGHT))
            // Rows of a uniform list are as wide as their content otherwise: short titles made
            // short hover areas, long ones ran past the panel without an ellipsis.
            .w_full()
            .px_2()
            .rounded_lg()
            .cursor_pointer()
            .when(is_current, |d| d.bg(p::active()))
            .when(played, |d| d.opacity(0.45))
            .hover(|d| d.bg(p::hover()).opacity(1.))
            .child(cover(track.thumbnail.clone(), 40., false))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .truncate()
                            .text_color(if is_current { p::accent() } else { p::text() })
                            .child(track.title.clone()),
                    )
                    .child(div().text_xs().truncate().text_color(p::muted()).child(track.artists.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(28.))
                    .flex()
                    .justify_end()
                    .map(|d| {
                        if is_current {
                            d.child(playing_bars(!self.player.paused, 16.))
                        } else {
                            d.child(
                                div().invisible().group_hover("queue-row", |d| d.visible()).child(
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
                        }
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.play_queue_index(ix, cx)))
            .into_any_element()
    }

    /// The queue as a virtual list: only the rows in view are built, so a long radio
    /// queue stays smooth while the player updates several times a second.
    fn render_queue(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let upcoming = self.queue_index.map_or(self.queue.len(), |i| self.queue.len().saturating_sub(i + 1));
        div()
            .flex()
            .flex_col()
            .w(px(320.))
            .h_full()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .h(px(52.))
                    .pl_4()
                    .pr_2()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p::text()).child("Warteschlange"))
                            .child(div().text_xs().text_color(p::faint()).child(format!("{upcoming} als Nächstes"))),
                    )
                    .child(
                        Button::new("clear-queue")
                            .ghost()
                            .xsmall()
                            .label("Leeren")
                            .tooltip("Alles nach dem aktuellen Song entfernen")
                            .disabled(upcoming == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.clear_upcoming(cx))),
                    ),
            )
            .child(
                div().relative().flex_1().min_h_0().child(
                    uniform_list(
                        "queue-list",
                        self.queue.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                            range.map(|ix| this.render_queue_row(ix, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.queue_scroll)
                    .size_full()
                    .px_2()
                    .pb_2(),
                ),
            )
    }

    fn render_lyrics(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if let Load::Ready(Some(lines)) = &self.synced {
            let current = self.synced_line;
            let rows = lines.iter().enumerate().map(|(ix, line)| {
                let at = line.at;
                let (color, size) = match current {
                    Some(c) if c == ix => (p::text(), rems(1.0)),
                    Some(c) if ix < c => (p::faint(), rems(0.875)),
                    _ => (p::muted(), rems(0.875)),
                };
                div()
                    .id(("synced-line", ix))
                    .py_1p5()
                    .text_size(size)
                    .line_height(rems(1.45))
                    .text_color(color)
                    .when(current == Some(ix), |d| d.font_weight(FontWeight::SEMIBOLD))
                    .cursor_pointer()
                    .hover(|d| d.text_color(p::text()))
                    .child(if line.text.is_empty() { "♪".to_string() } else { line.text.clone() })
                    .on_click(cx.listener(move |this, _, _, cx| this.bridge.update(cx, |b, cx| b.seek(at, cx))))
                    .into_any_element()
            });
            return div()
                .flex()
                .flex_col()
                .w(px(340.))
                .h_full()
                .flex_none()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(52.))
                        .px_4()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p::text())
                        .child("Songtext"),
                )
                .child(
                    div()
                        .id("synced-scroll")
                        .track_scroll(&self.lyrics_scroll)
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_5()
                        .pb_6()
                        .child(div().pb_2().font_family(p::MONO).text_xs().text_color(p::faint()).child("Quelle: LRCLIB"))
                        .children(rows),
                )
                .into_any_element();
        }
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
            _ => div().flex().justify_center().py_8().child(logo_loader("lyrics-loader", px(32.))).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .w(px(340.))
            .h_full()
            .flex_none()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(52.))
                    .px_4()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p::text())
                    .child("Songtext"),
            )
            .child(div().id("lyrics-scroll").flex_1().min_h_0().overflow_y_scrollbar().px_5().pb_6().child(body))
            .into_any_element()
    }

    fn volume_icon(&self) -> Lucide {
        match self.player.volume {
            0 => Lucide::VolumeX,
            1..=50 => Lucide::Volume1,
            _ => Lucide::Volume2,
        }
    }

    /// Shuffle, previous, play/pause, next, repeat. `big` is the fullscreen player's size.
    fn render_transport(&self, big: bool, cx: &mut Context<Self>) -> Div {
        let has_track = self.current().is_some();
        let play_size = if big { 60. } else { 38. };
        let button = |id: &'static str| {
            let b = Button::new(id).ghost();
            if big { b.large() } else { b.small() }
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(if big { 14. } else { 6. }))
            .child(
                mode_button(
                    "shuffle",
                    "app/shuffle.svg",
                    self.settings.shuffle,
                    big,
                    if self.settings.shuffle { "Zufallswiedergabe: an" } else { "Zufallswiedergabe: aus" },
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_shuffle(cx))),
            )
            .child(
                button("prev")
                    .icon(Icon::empty().path("app/skip-back.svg"))
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
            )
            .child(
                div()
                    .id("play-pause")
                    .mx(px(if big { 10. } else { 6. }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(play_size))
                    .rounded_full()
                    .bg(if has_track { p::text() } else { p::active() })
                    .text_color(p::frame())
                    .when(has_track, |d| d.cursor_pointer().hover(|d| d.bg(p::accent())))
                    .child(if self.player.buffering && !self.player.paused {
                        logo_loader("buffering-loader", px(20.))
                    } else {
                        Icon::empty()
                            .path(if self.player.paused || !has_track { "app/play.svg" } else { "app/pause.svg" })
                            .size(px(if big { 24. } else { 17. }))
                            .into_any_element()
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(
                button("next")
                    .icon(Icon::empty().path("app/skip-forward.svg"))
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
            )
            .child(
                mode_button(
                    "repeat",
                    if self.settings.repeat == Repeat::One { "app/repeat-once.svg" } else { "app/repeat.svg" },
                    self.settings.repeat != Repeat::Off,
                    big,
                    match self.settings.repeat {
                        Repeat::Off => "Wiederholen: aus",
                        Repeat::All => "Wiederholen: ganze Warteschlange",
                        Repeat::One => "Wiederholen: dieser Song",
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| this.cycle_repeat(cx))),
            )
    }

    /// Elapsed time, the progress bar and the length, in one row.
    fn render_progress(&self, cx: &mut Context<Self>) -> Div {
        let has_track = self.current().is_some();
        let duration = self.player.duration;
        let shown_time = match self.seeking {
            Some(fraction) => fraction as f64 * duration,
            None => self.player.time,
        };
        let fraction = if duration > 0. { (shown_time / duration) as f32 } else { 0. };
        let time = |text: String, align_end: bool| {
            div()
                .w(px(44.))
                .flex_none()
                .flex()
                .when(align_end, |d| d.justify_end())
                .font_family(p::MONO)
                .text_xs()
                .text_color(p::faint())
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .child(time(if has_track { api::format_time(shown_time) } else { "-:--".into() }, true))
            .child(div().flex_1().child(self.render_bar(
                "seek-bar",
                fraction,
                self.seek_bounds.clone(),
                BarDrag::Seek,
                has_track && duration > 0. && !self.player.ad,
                cx,
            )))
            .child(time(if has_track && duration > 0. { api::format_time(duration) } else { "-:--".into() }, false))
    }

    fn render_volume(&self, with_bar: bool, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("mute")
                    .ghost()
                    .small()
                    .icon(Icon::new(self.volume_icon()))
                    .tooltip(if self.player.volume == 0 { "Ton an" } else { "Stumm" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
            )
            .when(with_bar, |d| {
                d.child(div().w(px(88.)).child(self.render_bar(
                    "volume-bar",
                    self.player.volume as f32 / 100.,
                    self.volume_bounds.clone(),
                    BarDrag::Volume,
                    true,
                    cx,
                )))
            })
    }

    fn open_fullscreen(&mut self, open: bool, cx: &mut Context<Self>) {
        self.fullscreen = open && self.current().is_some();
        cx.notify();
    }

    /// Fetches and blurs the playing song's cover for the backdrop, once per song.
    fn ensure_backdrop(&mut self, cx: &mut Context<Self>) {
        if !self.settings.ambient {
            return;
        }
        let Some(track) = self.current().cloned() else { return };
        if self.backdrop_for.as_deref() == Some(track.video_id.as_str()) {
            return;
        }
        let id = track.video_id.clone();
        self.backdrop_for = Some(id.clone());
        let Some(url) = track.thumbnail.as_deref().map(backdrop::source_url) else {
            self.backdrop = None;
            return;
        };
        let load = cx.background_executor().spawn(backdrop::load(cx.http_client(), url));
        self._backdrop_task = cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| match result {
                Ok(image) => {
                    this.backdrop = Some((id, image));
                    cx.notify();
                }
                Err(err) => log::warn!("backdrop failed: {err:#}"),
            })
            .ok();
        });
    }

    /// A blurred, slowly drifting copy of the playing song's cover behind the main content,
    /// as if the page were frosted glass over it. A tiny version of the cover, stretched,
    /// does the blur.
    /// `width` is the whole content row, side panel included: the image keeps that size
    /// when a panel opens and is only cut off, so nothing behind the glass moves.
    fn render_ambient(&self, width: f32) -> Option<AnyElement> {
        if !self.settings.ambient {
            return None;
        }
        let (key, image) = self.backdrop.clone()?;
        let image = img(image)
            .absolute()
            .top_0()
            .left_0()
            .w(px(width))
            .h_full()
            .object_fit(ObjectFit::Cover);
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .overflow_hidden()
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .child(image)
                        .with_animation(
                            ElementId::Name(format!("ambient-fade-{key}").into()),
                            Animation::new(Duration::from_millis(1200)),
                            |layer, t| layer.opacity(0.9 * t),
                        ),
                )
                .child(div().absolute().top_0().left_0().size_full().bg(linear_gradient(
                    160.,
                    linear_color_stop(p::with_alpha(p::bg(), 0xc4), 0.),
                    linear_color_stop(p::with_alpha(p::bg(), 0xe8), 1.),
                )))
                .into_any_element(),
        )
    }

    fn render_player_bar(&self, compact: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let track = self.current().cloned();
        let menu = track.as_ref().map(|t| self.track_menu(t, None, cx));
        let has_track = track.is_some();
        let toggle_icon = |icon: Lucide, on: bool| Icon::new(icon).when(on, |i| i.text_color(p::accent()));

        let now_playing = div()
            .flex()
            .flex_1()
            .items_center()
            .gap_3()
            .min_w_0()
            .child(match &track {
                Some(t) => div()
                    .id("now-cover")
                    .group("now-cover")
                    .relative()
                    .flex_none()
                    .cursor_pointer()
                    .child(cover(t.thumbnail.clone(), 54., false))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .rounded(px(5.))
                            .bg(rgba(0x000000a0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .invisible()
                            .group_hover("now-cover", |d| d.visible())
                            .child(Icon::new(Lucide::Maximize2).size_4().text_color(rgb(0xffffff))),
                    )
                    .tooltip(|window, cx| Tooltip::new("Vollbild-Player").build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.open_fullscreen(true, cx)))
                    .into_any_element(),
                None => cover(None, 54., false),
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .child({
                        let album = track.as_ref().and_then(Track::album_page);
                        div()
                            .id("now-title")
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .text_color(if has_track { p::text() } else { p::muted() })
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
                            .child("Werbung · der Song startet gleich")
                            .into_any_element()
                    } else {
                        match &track {
                            // Each artist links to their own page.
                            Some(t) => self.render_artist_links("dock", t, cx),
                            None => div()
                                .text_xs()
                                .text_color(p::muted())
                                .child("Such dir oben einen Song aus")
                                .into_any_element(),
                        }
                    }),
            )
            // A quiet heart when the song is liked; rating and sharing are in the "…" menu.
            .when(self.like == Some(LikeStatus::Like), |d| {
                d.child(Icon::new(Lucide::Heart).size_3p5().flex_none().text_color(p::accent()))
            })
            .children(menu.map(|menu| {
                Button::new("now-menu")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .tooltip("Liken, Teilen und mehr")
                    // Opens upward from the button, so the button stays visible.
                    .dropdown_menu_with_anchor(Anchor::BottomLeft, move |m, window, cx| menu(m, window, cx))
            }));

        // Controls with the progress bar right under them, as wide as a reading line.
        let center = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if compact { 300. } else { 440. }))
            .items_center()
            .gap_1()
            .child(self.render_transport(false, cx))
            .child(div().w_full().max_w(px(560.)).child(self.render_progress(cx)));

        let extras = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .flex_1()
            .min_w_0()
            .child(
                Button::new("lyrics")
                    .ghost()
                    .small()
                    .icon(toggle_icon(Lucide::MicVocal, self.side_panel == Some(SidePanel::Lyrics)))
                    .tooltip("Songtext")
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Lyrics, cx))),
            )
            .child(
                Button::new("queue")
                    .ghost()
                    .small()
                    .icon(toggle_icon(Lucide::ListMusic, self.side_panel == Some(SidePanel::Queue)))
                    .tooltip("Warteschlange")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Queue, cx))),
            )
            .child(self.render_volume(!compact, cx))
            .child(
                Button::new("fullscreen")
                    .ghost()
                    .small()
                    .icon(Icon::new(Lucide::Maximize2))
                    .tooltip("Vollbild-Player")
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.open_fullscreen(true, cx))),
            );

        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(80.))
            .px_3()
            .gap_4()
            .rounded_xl()
            .bg(p::glass_dock())
            .border_1()
            .border_color(p::glass_border())
            .child(now_playing)
            .child(center)
            .child(extras.when(compact, |d| d.w_auto()))
    }

    /// The song big: cover, title, controls and progress over a dim copy of the cover.
    /// The lyrics or the queue can sit beside it.
    fn render_fullscreen(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(track) = self.current().cloned() else { return div().into_any_element() };
        let liked = self.like == Some(LikeStatus::Like);
        let disliked = self.like == Some(LikeStatus::Dislike);
        let share = track.share_url();
        let big = track.thumbnail.as_deref().map(large_cover);
        let toggle_icon = |icon: Lucide, on: bool| Icon::new(icon).when(on, |i| i.text_color(p::accent()));
        let album = track.album_page();

        let info = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_6()
            .w(px(460.))
            .flex_none()
            .child(
                div()
                    .size(px(380.))
                    .rounded(px(12.))
                    .shadow_2xl()
                    .child(cover(big.clone(), 380., false)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .truncate()
                            .text_color(p::text())
                            .child(track.title.clone()),
                    )
                    // Each artist on its own, linked to their page.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .max_w_full()
                            .text_base()
                            .text_color(p::muted())
                            .children(track.artist_pages().into_iter().enumerate().map(|(ix, (name, page))| {
                                let comma = ix > 0;
                                div()
                                    .id(ElementId::NamedInteger("fs-artist".into(), ix as u64))
                                    .when(comma, |d| d.child(", "))
                                    .child(
                                        div()
                                            .when(page.is_some(), |d| d.cursor_pointer().hover(|d| d.text_color(p::text()).underline()))
                                            .child(name),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(page) = &page {
                                            this.fullscreen = false;
                                            this.navigate(Route::Collection(page.clone()), cx);
                                        }
                                    }))
                            })),
                    )
                    .children(track.album.clone().map(|name| {
                        div()
                            .id("fs-album")
                            .max_w_full()
                            .text_sm()
                            .truncate()
                            .text_color(p::faint())
                            .when(album.is_some(), |d| d.cursor_pointer().hover(|d| d.text_color(p::muted()).underline()))
                            .child(name)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(album) = &album {
                                    this.fullscreen = false;
                                    this.navigate(Route::Collection(album.clone()), cx);
                                }
                            }))
                    })),
            )
            .child(self.render_progress(cx))
            .child(self.render_transport(true, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("fs-like")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::ThumbsUp).when(liked, |i| i.text_color(p::accent())))
                            .tooltip(if liked { "Like entfernen" } else { "Liken" })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_like(cx))),
                    )
                    .child(
                        Button::new("fs-dislike")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::ThumbsDown).when(disliked, |i| i.text_color(p::accent())))
                            .tooltip(if disliked { "Dislike entfernen" } else { "Gefällt mir nicht" })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_dislike(cx))),
                    )
                    .child(
                        Button::new("fs-share")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Link))
                            .tooltip("Link kopieren")
                            .on_click(cx.listener(move |this, _, _, cx| this.copy_link(share.clone(), cx))),
                    )
                    .child(
                        Button::new("fs-lyrics")
                            .ghost()
                            .small()
                            .icon(toggle_icon(Lucide::MicVocal, self.side_panel == Some(SidePanel::Lyrics)))
                            .tooltip("Songtext")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Lyrics, cx))),
                    )
                    .child(
                        Button::new("fs-queue")
                            .ghost()
                            .small()
                            .icon(toggle_icon(Lucide::ListMusic, self.side_panel == Some(SidePanel::Queue)))
                            .tooltip("Warteschlange")
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Queue, cx))),
                    )
                    .child(self.render_volume(true, cx)),
            );

        let side = self.side_panel.map(|panel| {
            div()
                .h(px(560.))
                .max_h_full()
                .rounded_xl()
                .overflow_hidden()
                .bg(p::with_alpha(p::bg(), 0xd0))
                .border_1()
                .border_color(p::border())
                .child(match panel {
                    SidePanel::Queue => self.render_queue(cx).into_any_element(),
                    SidePanel::Lyrics => self.render_lyrics(cx).into_any_element(),
                })
        });

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(p::frame())
            // A dim, cropped copy of the cover tints the background.
            .children(big.map(|url| {
                img(url)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .opacity(0.22)
            }))
            .child(
                div().absolute().top_0().left_0().size_full().bg(linear_gradient(
                    180.,
                    linear_color_stop(p::with_alpha(p::frame(), 0x80), 0.),
                    linear_color_stop(p::frame(), 0.9),
                )),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_16()
                    .px_12()
                    .child(info)
                    .children(side),
            )
            .child(
                div().absolute().top(px(12.)).left(px(12.)).child(
                    Button::new("close-fullscreen")
                        .ghost()
                        .icon(Icon::new(IconName::ChevronDown))
                        .label("Verkleinern")
                        .tooltip("Zurück zur App (Esc)")
                        .on_click(cx.listener(|this, _, _, cx| this.open_fullscreen(false, cx))),
                ),
            )
            .into_any_element()
    }
}

impl Render for YtmApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_FRAME: std::sync::Once = std::sync::Once::new();
        FIRST_FRAME.call_once(|| log::info!("first frame rendered"));
        let panel = self.side_panel.filter(|_| self.overlay.is_none() && self.current().is_some());
        let focus_handle = self.focus_handle.clone();
        // The border is drawn by `card_corners` on top, so pictures inside cannot cover it.
        let card = || div().rounded(px(CARD_RADIUS)).overflow_hidden().bg(p::glass());
        let fullscreen = self.fullscreen && self.overlay.is_none() && self.current().is_some();
        // The dock is as wide as the content column; narrow, it drops the volume bar.
        let panel_width = match panel {
            Some(SidePanel::Queue) => 328.,
            Some(SidePanel::Lyrics) => 348.,
            None => 0.,
        };
        // The dock spans the content and the side panel, so the panel takes nothing from it.
        let _ = panel_width;
        let dock_width = f32::from(window.viewport_size().width) - self.sidebar_width() - 16.;
        let compact_dock = dock_width < 860.;
        div()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.move_drag(event.position, cx);
                    } else {
                        this.end_drag(cx);
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)))
            // The mouse's side buttons go back and forth, as in a browser.
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.go_back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.go_forward(cx)),
            )
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, cx| this.end_drag(cx)))
            .flex()
            .flex_col()
            .size_full()
            .bg(p::frame())
            .font_family(p::FONT)
            .text_color(p::text())
            .child(smooth_scroll())
            .child(self.render_title_bar(window, cx))
            .when(fullscreen, |d| d.child(self.render_fullscreen(cx)))
            .when(!fullscreen, |d| d.child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .pr_2()
                    .pb_2()
                    // A click gives the keyboard back to the player first; a text field that is
                    // clicked takes it again in the bubble phase.
                    .capture_any_mouse_down(move |_, window, cx| window.focus(&focus_handle, cx))
                    .child(self.render_sidebar(cx))
                    // The content and its side panel, with the player docked under both.
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_h_0()
                                    .gap_2()
                                    .child(
                                        card()
                                            .relative()
                                            .flex()
                                            .flex_col()
                                            .flex_1()
                                            .min_w_0()
                                            .bg(p::bg())
                                            .children(self.render_ambient(dock_width))
                                            .child(div().relative().flex().flex_col().size_full().child(self.render_content(cx)))
                                            .child({
                                                let width = self.content_width.clone();
                                                let entity = cx.entity().downgrade();
                                                canvas(
                                                    move |bounds, window, _| {
                                                        let measured = f32::from(bounds.size.width);
                                                        if (width.get() - measured).abs() > 1. {
                                                            width.set(measured);
                                                            // Lay out again with the new width on the next frame.
                                                            let entity = entity.clone();
                                                            window.on_next_frame(move |_, cx| {
                                                                entity.update(cx, |_, cx| cx.notify()).ok();
                                                            });
                                                        }
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .top_0()
                                                .left_0()
                                                .size_full()
                                            })
                                            .children(card_corners()),
                                    )
                                    .map(|d| match panel {
                                        Some(SidePanel::Queue) => {
                                            d.child(card().relative().flex_none().child(self.render_queue(cx)).children(card_corners()))
                                        }
                                        Some(SidePanel::Lyrics) => {
                                            d.child(card().relative().flex_none().child(self.render_lyrics(cx)).children(card_corners()))
                                        }
                                        None => d,
                                    }),
                            )
                            .child(self.render_player_bar(compact_dock, cx)),
                    ),
            ))
            .when(self.overlay.is_none() && std::env::var_os("YTM_WEB_VISIBLE").is_some(), |d| {
                d.child(
                    div()
                        .absolute()
                        .right(px(16.))
                        .bottom(px(100.))
                        .w(px(360.))
                        .h(px(220.))
                        .child(self.bridge.read(cx).webview().clone()),
                )
            })
            .children(self.notice.clone().map(|notice| {
                div()
                    .absolute()
                    .bottom(px(104.))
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
                            .border_color(p::border_strong())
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
    div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p::muted()).child(text)
}

/// Row heights, covers and text of the sidebar for each size in Settings.
#[derive(Clone, Copy)]
struct SidebarMetrics {
    width: f32,
    /// The sidebar with icons and covers only.
    collapsed_width: f32,
    nav_height: f32,
    nav_text: f32,
    icon: f32,
    row_height: f32,
    cover: f32,
    title_text: f32,
    sub_text: f32,
}

impl SidebarMetrics {
    fn of(size: SidebarSize) -> Self {
        match size {
            SidebarSize::Kompakt => Self {
                width: 248.,
                collapsed_width: 62.,
                nav_height: 34.,
                nav_text: 13.5,
                icon: 16.,
                row_height: 46.,
                cover: 34.,
                title_text: 13.5,
                sub_text: 12.,
            },
            SidebarSize::Normal => Self {
                width: 276.,
                collapsed_width: 70.,
                nav_height: 40.,
                nav_text: 14.5,
                icon: 18.,
                row_height: 56.,
                cover: 42.,
                title_text: 14.5,
                sub_text: 12.5,
            },
            SidebarSize::Gross => Self {
                width: 308.,
                collapsed_width: 78.,
                nav_height: 46.,
                nav_text: 16.,
                icon: 20.,
                row_height: 64.,
                cover: 50.,
                title_text: 16.,
                sub_text: 13.5,
            },
        }
    }
}

/// A YouTube Music cover URL asked for at 800 px; other URLs stay as they are.
fn large_cover(url: &str) -> String {
    let resizable = url.contains("googleusercontent.com") || url.contains("ggpht.com");
    match url.rfind("=w").or_else(|| url.rfind("=s")) {
        Some(ix) if resizable => format!("{}=w800-h800-l90-rj", &url[..ix]),
        _ => url.to_string(),
    }
}
const TITLE_BAR_HEIGHT: f32 = 48.;
const QUEUE_ROW_HEIGHT: f32 = 56.;
/// Corner radius of the content card and side panels.
const CARD_RADIUS: f32 = 12.;

/// The sign of the playing song: four bars in the accent that bounce while music plays,
/// each a little behind the one before, and rest low when paused.
fn playing_bars(playing: bool, height: f32) -> AnyElement {
    let bar_width = (height / 6.).max(2.);
    div()
        .flex()
        .items_end()
        .gap(px(bar_width * 0.6))
        .h(px(height))
        .children((0..4).map(|ix| {
            let bar = div().w(px(bar_width)).rounded(px(bar_width / 2.)).bg(p::accent());
            if !playing {
                return bar.h(px(height * [0.35, 0.6, 0.45, 0.3][ix])).into_any_element();
            }
            bar.with_animation(
                ElementId::NamedInteger("playing-bar".into(), ix as u64),
                Animation::new(Duration::from_millis(900 + ix as u64 * 130)).repeat(),
                move |bar, t| {
                    // Up and down once per cycle, offset per bar.
                    let phase = (t + ix as f32 * 0.23) * std::f32::consts::TAU;
                    let level = 0.25 + 0.75 * (0.5 - 0.5 * phase.cos());
                    bar.h(px(height * level))
                },
            )
            .into_any_element()
        }))
        .into_any_element()
}

/// GPUI clips a card's content to a rectangle, so an image inside would fill the card's
/// round corners. These lie over the corners in the window's frame color, then the
/// card's border is drawn over everything.
fn card_corners() -> Vec<AnyElement> {
    let quarter = std::f32::consts::FRAC_PI_2;
    let corner = |turns: f32| {
        svg()
            .path("app/corner.svg")
            .absolute()
            .size(px(CARD_RADIUS))
            .text_color(p::frame())
            .with_transformation(Transformation::rotate(radians(quarter * turns)))
    };
    vec![
        corner(0.).top_0().left_0().into_any_element(),
        corner(1.).top_0().right_0().into_any_element(),
        corner(2.).bottom_0().right_0().into_any_element(),
        corner(3.).bottom_0().left_0().into_any_element(),
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .rounded(px(CARD_RADIUS))
            .border_1()
            .border_color(p::glass_border())
            .into_any_element(),
    ]
}

/// Shuffle or repeat: the icon in the accent on a soft accent pill with a dot under it
/// while the mode is on, so the state shows without opening the queue.
fn mode_button(id: &'static str, icon: &'static str, on: bool, big: bool, tooltip: &'static str) -> Stateful<Div> {
    let size = if big { 46. } else { 34. };
    div()
        .id(id)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .cursor_pointer()
        .text_color(if on { p::accent() } else { p::muted() })
        .when(on, |d| d.bg(p::accent_soft()))
        .hover(move |d| if on { d } else { d.bg(p::hover()).text_color(p::text()) })
        .child(Icon::empty().path(icon).size(px(if big { 22. } else { 17. })))
        .when(on, |d| {
            d.child(
                div()
                    .absolute()
                    .bottom(px(if big { 4. } else { 3. }))
                    .left(relative(0.5))
                    .ml(px(-2.))
                    .size(px(4.))
                    .rounded_full()
                    .bg(p::accent()),
            )
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
}

/// A keyboard shortcut, as a small key cap.
fn kbd(text: &'static str) -> impl IntoElement {
    div()
        .flex_none()
        .px_1p5()
        .py_0p5()
        .rounded(px(4.))
        .border_1()
        .border_color(p::border_strong())
        .font_family(p::MONO)
        .text_xs()
        .text_color(p::faint())
        .child(text)
}

/// A titled group of settings rows.
fn settings_card(title: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .rounded_xl()
        .bg(p::wash(0x08))
        .border_1()
        .border_color(p::glass_border())
        .child(
            div()
                .px_5()
                .pt_4()
                .pb_3()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p::text())
                .child(title),
        )
        .children(rows)
        .into_any_element()
}

fn settings_row(title: &'static str, hint: &'static str, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_6()
        .px_5()
        .py_3p5()
        .border_t_1()
        .border_color(p::border())
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w_0()
                .child(div().text_sm().text_color(p::text()).child(title))
                .child(div().text_xs().line_height(rems(1.35)).text_color(p::muted()).child(hint)),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// "gerade eben", "vor 5 Min.", "vor 2 Std."
fn since(at: Instant) -> String {
    let minutes = at.elapsed().as_secs() / 60;
    match minutes {
        0 => "gerade eben".into(),
        1..=59 => format!("vor {minutes} Min."),
        _ => format!("vor {} Std.", minutes / 60),
    }
}

/// `2026-11-27` as `27.11.2026`.
fn german_date(iso: &str) -> String {
    let parts: Vec<&str> = iso.split('-').collect();
    match parts.as_slice() {
        [year, month, day] => format!("{day}.{month}.{year}"),
        _ => iso.to_string(),
    }
}

fn cover(url: Option<String>, size: f32, round: bool) -> AnyElement {
    // A rounded frame does not clip its image in GPUI, so the image is rounded the same way.
    let radius = if round { px(size / 2.) } else { px((size / 10.).clamp(3., 8.)) };
    let frame = div().size(px(size)).flex_none().overflow_hidden().bg(p::raised()).rounded(radius);
    match url {
        Some(url) => frame
            .child(img(url).size_full().rounded(radius).object_fit(ObjectFit::Cover))
            .into_any_element(),
        None => frame
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(Lucide::Music).size_4().text_color(p::faint()))
            .into_any_element(),
    }
}

/// The songs on a shelf, in order, to play as one list.
fn shelf_tracks(items: &[ShelfItem]) -> Rc<Vec<Track>> {
    Rc::new(
        items
            .iter()
            .filter_map(|i| match i {
                ShelfItem::Track(t) => Some(t.clone()),
                _ => None,
            })
            .collect(),
    )
}

/// What a shelf holds, when it holds one kind only.
fn shelf_kind(items: &[ShelfItem]) -> Option<TileKind> {
    let mut kinds = items.iter().map(|item| match item {
        ShelfItem::Track(_) => TileKind::Song,
        ShelfItem::Collection(c) => TileKind::of(&c.kind),
    });
    let first = kinds.next()?;
    kinds.all(|k| k == first).then_some(first)
}

/// The subtitle with what the tile is in front, unless YouTube Music already says it.
/// Makes the accent the app's and the components' highlight color.
/// Moves a scroll view to the offset `to` over `seconds`, easing out. Scrolling it by hand
/// meanwhile stops the glide where it is.
fn glide(handle: ScrollHandle, to: Point<Pixels>, seconds: f32, cx: &mut Context<YtmApp>) -> Task<()> {
    let from = handle.offset();
    let start = Instant::now();
    cx.spawn(async move |this, cx| {
        let mut last = from;
        loop {
            if handle.offset() != last {
                break;
            }
            let t = (start.elapsed().as_secs_f32() / seconds).min(1.);
            let eased = 1. - (1. - t).powi(3);
            last = point(from.x + (to.x - from.x) * eased, from.y + (to.y - from.y) * eased);
            handle.set_offset(last);
            if this.update(cx, |_, cx| cx.notify()).is_err() || t >= 1. {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(8)).await;
        }
    })
}

/// Hands the current theme (with its accent) to the components and the window.
fn apply_accent(cx: &mut App) {
    p::apply_theme(cx);
    // Windows asks for always-visible scrollbars; the app shows them only while scrolling.
    Theme::set_scrollbar_mode(ScrollbarMode::Scrolling, cx);
    Theme::global_mut(cx).font_family = p::FONT.into();
}

/// The app's own typeface, Onest (SIL OFL, see assets/fonts/Onest-OFL.txt).
fn register_fonts(cx: &mut App) {
    let fonts = vec![
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Regular.ttf").as_slice()),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Medium.ttf").as_slice()),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Onest-SemiBold.ttf").as_slice()),
        std::borrow::Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Bold.ttf").as_slice()),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        log::warn!("could not load the app font: {err:#}");
    }
}

fn kind_subtitle(kind: TileKind, subtitle: &str) -> String {
    let subtitle = subtitle.trim().replace(" • ", " · ");
    if subtitle.is_empty() {
        return kind.label().into();
    }
    let lower = subtitle.to_lowercase();
    let says_kind = ["song", "album", "single", "ep", "playlist", "künstler", "artist", "video", "episode", "podcast"]
        .iter()
        .any(|word| lower.starts_with(word));
    if says_kind { subtitle } else { format!("{} · {subtitle}", kind.label()) }
}

/// A card on a shelf. Artists are round and centered; songs show a play button on hover;
/// albums and playlists are square. The subtitle starts with what it is.
fn tile(id: ElementId, thumbnail: Option<String>, title: String, subtitle: String, kind: TileKind, playing: bool) -> Stateful<Div> {
    sized_tile(id, thumbnail, title, subtitle, kind, playing, TILE_COVER)
}

/// The cover of a tile at its usual size.
const TILE_COVER: f32 = 156.;
/// The space between tiles, and between song columns, on a carousel.
const SHELF_GAP: f32 = 8.;
/// A tile is its cover plus this padding.
const TILE_PADDING: f32 = 16.;

/// How wide each of the items is when as many whole ones as fit share `width`, at least `min` wide.
fn fit_whole(width: f32, min: f32) -> Option<f32> {
    if width <= 0. {
        return None;
    }
    let count = ((width + SHELF_GAP) / (min + SHELF_GAP)).floor().max(1.);
    Some(((width - SHELF_GAP * (count - 1.)) / count).floor())
}

/// How wide song columns are on a carousel of `width`: as many whole ones as fit.
fn song_column_width(width: f32) -> f32 {
    fit_whole(width, 280.).unwrap_or(320.)
}

/// The cover size at which tiles fill a carousel of `width` exactly, none cut at the edge.
fn fitted_cover(width: f32) -> f32 {
    fit_whole(width, TILE_COVER - 8. + TILE_PADDING).map_or(TILE_COVER, |tile| tile - TILE_PADDING)
}

fn sized_tile(
    id: ElementId,
    thumbnail: Option<String>,
    title: String,
    subtitle: String,
    kind: TileKind,
    playing: bool,
    size: f32,
) -> Stateful<Div> {
    #[allow(non_snake_case)]
    let SIZE = size;
    let round = kind == TileKind::Artist;
    let overlay = (kind == TileKind::Song).then(|| {
        div()
            .absolute()
            .right(px(8.))
            .bottom(px(8.))
            .size(px(36.))
            .rounded_full()
            .bg(p::accent())
            .shadow_md()
            .flex()
            .items_center()
            .justify_center()
            .invisible()
            .group_hover("tile", |d| d.visible())
            .child(Icon::new(IconName::Play).size_4().text_color(p::frame()))
    });
    div()
        .id(id)
        .group("tile")
        .flex()
        .flex_col()
        .gap_2p5()
        .w(px(SIZE + 16.))
        .flex_none()
        .p_2()
        .rounded_lg()
        .cursor_pointer()
        .hover(|d| d.bg(p::hover()))
        .when(round, |d| d.items_center())
        .child(div().relative().child(cover(thumbnail, SIZE, round)).children(overlay))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .w_full()
                .min_w_0()
                .when(round, |d| d.items_center())
                .child(
                    div()
                        .w_full()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .truncate()
                        .when(round, |d| d.text_center())
                        .text_color(if playing { p::accent() } else { p::text() })
                        .child(title),
                )
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .truncate()
                        .when(round, |d| d.text_center())
                        .text_color(p::muted())
                        .child(kind_subtitle(kind, &subtitle)),
                ),
        )
}

fn centered(child: impl IntoElement) -> AnyElement {
    div().size_full().flex().items_center().justify_center().child(child).into_any_element()
}

fn loading() -> AnyElement {
    div().py_16().flex().justify_center().child(logo_loader("page-loader", px(44.))).into_any_element()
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
