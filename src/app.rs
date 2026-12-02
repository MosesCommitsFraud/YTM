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
    input::{Enter, Input, InputEvent, InputState, MoveDown, MoveUp},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    scroll::{ScrollableElement as _, Scrollbar},
};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{Easing as TransformEasing, TimedTransformation};
use gpui_kit::component::Disableable as _;
use serde_json::Value;

use crate::api::{self, Collection, CollectionKind, CollectionPage, LikeStatus, Lyrics, SearchResults, Shelf, ShelfItem, Track};
use crate::bridge::{self, Bridge, BridgeEvent, PlayerState};
use crate::backdrop;
use crate::media::{MediaCommand, SystemMedia};
use crate::palette as p;
use crate::discord::{Discord, Presence};
use crate::i18n::{self, Language};
use crate::tr;
use crate::download::{self, Downloader};
use crate::loader::{logo_loader, logo_loader_in};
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
            Route::Home => i18n::t("Start").into(),
            Route::Explore => i18n::t("Entdecken").into(),
            Route::Search(query) => tr!("„{query}“", "“{query}”"),
            Route::Library => i18n::t("Bibliothek").into(),
            Route::Collection(collection) => collection.title.clone(),
            Route::Shelf(shelf) => shelf.title.clone(),
            Route::Settings => i18n::t("Einstellungen").into(),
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
        title: i18n::t("Lieblingssongs").into(),
        subtitle: String::new(),
        thumbnail: None,
        kind: CollectionKind::Playlist,
    }
}

fn history() -> Collection {
    Collection {
        browse_id: api::HISTORY_ID.into(),
        title: i18n::t("Verlauf").into(),
        subtitle: i18n::t("Zuletzt gehört").into(),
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
            SettingsSection::General => i18n::t("Allgemein"),
            SettingsSection::Look => i18n::t("Darstellung"),
            SettingsSection::Integrations => i18n::t("Integrationen"),
            SettingsSection::Mods => i18n::t("Mods & Downloads"),
            SettingsSection::Version => i18n::t("Version"),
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
            TileKind::Song => i18n::t("Song"),
            TileKind::Album => i18n::t("Album"),
            TileKind::Playlist => i18n::t("Playlist"),
            TileKind::Artist => i18n::t("Künstler"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum SidePanel {
    Queue,
    Lyrics,
    /// Songs, playlists and artists like the playing one, as YouTube Music's "Related" tab.
    Related,
}

/// The dialog that renames, describes, shares or deletes one of the account's playlists.
struct PlaylistEditor {
    collection: Collection,
    /// The playlist's page, for whether it is the account's own and its current settings.
    page: Load<Rc<CollectionPage>>,
    privacy: api::Privacy,
    /// The dialog asks "really delete?" instead of showing the fields.
    confirm_delete: bool,
    /// A save or delete is on its way.
    busy: bool,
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
    /// The suggestion picked with the arrow keys; Enter searches for it.
    suggestion_ix: Option<usize>,

    queue: Rc<Vec<Track>>,
    queue_index: Option<usize>,
    queue_source: QueueSource,
    side_panel: Option<SidePanel>,
    /// The fullscreen player is open.
    fullscreen: bool,
    /// The width of the content card at the last frame.
    content_width: Rc<Cell<f32>>,
    /// The content's width with no panel open and the sidebar expanded, measured with the
    /// layout of the same frame (see `width_slack`): what the library's tiles are sized for.
    content_reference: Rc<Cell<f32>>,
    /// Song lengths looked up for songs whose list did not carry one (home shelves, Related),
    /// by video id; and the ids asked for, so each is asked once.
    durations: Rc<RefCell<HashMap<String, String>>>,
    durations_asked: Rc<RefCell<std::collections::HashSet<String>>>,
    queue_scroll: UniformListScrollHandle,
    /// The sidebar's playlists, for the fades at its edges.
    sidebar_scroll: ScrollHandle,
    /// Fades that have shown once, so they can fade out again.
    fades_shown: RefCell<std::collections::HashSet<String>>,
    /// A song radio was started and its list has not arrived yet.
    radio_pending: bool,
    /// The "add to playlist" dialog is open for this song.
    playlist_picker: Option<Track>,
    /// The dialog's filter field, and its list.
    picker_input: Entity<InputState>,
    picker_scroll: ScrollHandle,
    /// The part of Settings that is open.
    settings_section: SettingsSection,
    /// The blurred cover behind the main content, and the song it belongs to.
    backdrop: Option<(String, Arc<RenderImage>)>,
    backdrop_for: Option<String>,
    _backdrop_task: Task<()>,
    /// Lyrics of the current song: `Ready(None)` when it has none.
    lyrics: Load<Option<Lyrics>>,
    /// The "Related" tab of the current song: where it is fetched from, and what it holds.
    /// Fetched only while its panel is open.
    related_browse_id: Option<String>,
    related: Load<Rc<api::Related>>,
    _related_task: Task<()>,
    /// The inline "new playlist" field, and the song to put in it.
    new_playlist_input: Entity<InputState>,
    creating_playlist: Option<Option<Track>>,
    /// Playlists made in the app that the library has not listed yet: YouTube Music takes
    /// a few seconds to include a new one, and until then they are added to it here.
    created_playlists: Vec<Collection>,
    /// Playlists deleted in the app, kept out of the library while YouTube Music still lists them.
    deleted_playlists: std::collections::HashSet<String>,
    playlist_editor: Option<PlaylistEditor>,
    edit_name_input: Entity<InputState>,
    edit_description_input: Entity<InputState>,

    player: PlayerState,
    like: Option<LikeStatus>,
    /// Where the song is being dragged to, 0..1, while the mouse holds the progress bar.
    seeking: Option<f32>,
    drag: Option<BarDrag>,
    /// The bar under the mouse, which swells and shows its knob.
    bar_hover: Option<BarDrag>,
    /// A bar has been hovered once, so a bar that is let go shrinks back with an animation
    /// (at start the bars are drawn at rest right away).
    bar_animate: bool,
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
    /// The downloaded and verified update, while it waits for the restart.
    update_payload: Option<updater::Downloaded>,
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
    /// Paused while the requested song was still loading: keep it paused once it arrives.
    pause_on_load: bool,
    /// The song the page was last told may follow the current one (see `allowed_next`).
    next_sent: Option<Option<String>>,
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
        // First, so every text from here on is in the chosen language.
        i18n::set_language(Settings::load().language);
        let bridge = cx.new(|cx| Bridge::new(window, cx));
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Songs, Alben, Künstler suchen")));
        let new_playlist_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Name der Playlist")));
        let folder_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Name des Ordners")));
        let picker_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Playlist suchen oder neu benennen")));
        let edit_name_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Name der Playlist")));
        let edit_description_input = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("Beschreibung (optional)")));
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
            cx.subscribe_in(&picker_input, window, |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.picker_scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
                // Enter takes the only playlist left, or makes a new one with the name typed.
                InputEvent::PressEnter { .. } => {
                    let query = input.read(cx).value().trim().to_string();
                    let Some(track) = this.playlist_picker.clone() else { return };
                    let matches = this.picker_playlists(&query);
                    if matches.len() == 1 {
                        this.add_to_playlist(matches[0].clone(), track, cx);
                        this.close_playlist_picker(window, cx);
                    } else if matches.is_empty() && !query.is_empty() {
                        this.creating_playlist = Some(Some(track));
                        this.create_playlist(query, cx);
                        this.close_playlist_picker(window, cx);
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&edit_name_input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save_playlist_edit(window, cx);
                }
            }),
            cx.subscribe_in(&edit_description_input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.save_playlist_edit(window, cx);
                }
            }),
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
            suggestion_ix: None,
            queue: Rc::new(Vec::new()),
            queue_index: None,
            queue_source: QueueSource::Radio,
            side_panel: None,
            fullscreen: false,
            content_width: Rc::new(Cell::new(900.)),
            content_reference: Rc::new(Cell::new(0.)),
            durations: Rc::new(RefCell::new(HashMap::new())),
            durations_asked: Rc::new(RefCell::new(std::collections::HashSet::new())),
            queue_scroll: UniformListScrollHandle::new(),
            sidebar_scroll: ScrollHandle::new(),
            fades_shown: RefCell::new(Default::default()),
            radio_pending: false,
            playlist_picker: None,
            picker_input,
            picker_scroll: ScrollHandle::new(),
            settings_section: SettingsSection::General,
            backdrop: None,
            backdrop_for: None,
            _backdrop_task: Task::ready(()),
            lyrics: Load::Idle,
            related_browse_id: None,
            related: Load::Idle,
            _related_task: Task::ready(()),
            new_playlist_input,
            creating_playlist: None,
            created_playlists: Vec::new(),
            deleted_playlists: Default::default(),
            playlist_editor: None,
            edit_name_input,
            edit_description_input,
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
            update_payload: None,
            _update_task: Task::ready(()),
            _save_window_task: Task::ready(()),
            discord: None,
            discord_sent: None,
            resume_at: None,
            signing_out: false,
            play_requested: None,
            pause_on_load: false,
            next_sent: None,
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
            bar_hover: None,
            bar_animate: false,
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
            [("home", i18n::t("Start")), ("explore", i18n::t("Entdecken")), ("library", i18n::t("Bibliothek")), ("liked", i18n::t("Lieblingssongs"))];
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
            i18n::t("Fenster & System"),
            vec![
                settings_row(i18n::t("Startseite"), i18n::t("Mit welcher Seite die App öffnet."), page_buttons),
                settings_row(
                    i18n::t("Benachrichtigungen"),
                    i18n::t("Zeigt den neuen Song, wenn die App im Hintergrund ist."),
                    AppSwitch::new("system-notifications")
                        .checked(self.settings.notifications)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.settings.notifications = *checked;
                            this.settings.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                settings_row(
                    i18n::t("Lautstärke nach Gehör"),
                    i18n::t("Der Regler folgt dem Gehör, statt die Stärke des Signals linear zu stellen: jeder Schritt klingt gleich groß. Wirkt nach einem Neustart."),
                    AppSwitch::new("system-exp-volume")
                        .checked(self.settings.exponential_volume)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.settings.exponential_volume = *checked;
                            this.settings.save();
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
                settings_row(
                    i18n::t("Immer im Vordergrund"),
                    i18n::t("Das Fenster bleibt über anderen Fenstern."),
                    AppSwitch::new("system-on-top")
                        .checked(window_on_top)
                        .on_click(cx.listener(|this, checked: &bool, window, cx| this.set_always_on_top(*checked, window, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    i18n::t("Mit Windows starten"),
                    i18n::t("Öffnet YTM bei der Anmeldung an Windows."),
                    AppSwitch::new("system-autostart")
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
            self.show_notice(i18n::t("Für Downloads bitte yt-dlp installieren: winget install yt-dlp"), cx);
            return;
        }
        let dir = self.download_dir();
        let added = tracks.into_iter().filter(|track| self.downloads.add(track.clone(), dir.clone())).count();
        match added {
            0 => self.show_notice(i18n::t("Schon in den Downloads"), cx),
            1 => self.show_notice(i18n::t("Download gestartet"), cx),
            n => self.show_notice(tr!("{n} Songs werden heruntergeladen", "Downloading {n} songs"), cx),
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
                            download::Status::Done(_) => this.show_notice(tr!("Gespeichert: {title}", "Saved: {title}"), cx),
                            download::Status::Failed(err) => this.show_notice(tr!("Download fehlgeschlagen: {err}", "Download failed: {err}"), cx),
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
        self.show_notice(i18n::t("Abmelden …"), cx);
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
                        // For screenshots of a panel: YTM_SELFTEST_PANEL=queue, lyrics or related.
                        self.side_panel = match std::env::var("YTM_SELFTEST_PANEL").as_deref() {
                            Ok("queue") => Some(SidePanel::Queue),
                            Ok("lyrics") => Some(SidePanel::Lyrics),
                            Ok("related") => Some(SidePanel::Related),
                            _ => None,
                        };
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
                // A new page knows nothing of the queue yet.
                self.next_sent = None;
                self.send_allowed_next(cx);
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
                let before = self.player.clone();
                let line_before = self.synced_line;
                self.player = state.clone();
                // Paused while it loaded: the page starts the song anyway, so stop it again.
                if self.pause_on_load && self.song_loaded() && !state.ad {
                    if !state.paused {
                        self.bridge.update(cx, |b, cx| b.set_paused(true, cx));
                    }
                    self.player.paused = true;
                }
                // Until the page knows the song's length, show the listed one. Once it does, its
                // own is right: the listed length may belong to another version of the song.
                if let Some(listed) = self
                    .current()
                    .filter(|t| state.video_id.as_deref() == Some(t.video_id.as_str()))
                    .and_then(|t| t.duration.as_deref())
                    .and_then(lyrics::parse_duration)
                {
                    if listed > 0. && self.player.duration <= 0. {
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
                self.send_allowed_next(cx);
                self.report_to_system(cx);
                self.report_to_discord();
                self.follow_synced_line(cx);
                self.update_taskbar();
                // The page reports about four times a second; the screen shows whole seconds.
                // Redraw only when something shown changes, not for every report.
                let now = &self.player;
                let shown_changed = before.video_id != now.video_id
                    || before.paused != now.paused
                    || before.buffering != now.buffering
                    || before.ad != now.ad
                    || before.volume != now.volume
                    || (before.duration - now.duration).abs() > 0.5
                    || before.time.floor() != now.time.floor()
                    || line_before != self.synced_line;
                if !shown_changed {
                    return;
                }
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
        // A refresh keeps the list it has on screen until the new one is there.
        if !matches!(self.library, Load::Ready(_)) {
            self.library = Load::Loading;
        }
        let request = self.request(api::library_playlists_request(), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        let mut list = api::parse_library_playlists(&value);
                        log::info!("library: {} playlists", list.len());
                        this.created_playlists.retain(|made| !list.iter().any(|c| c.browse_id == made.browse_id));
                        list.splice(0..0, this.created_playlists.iter().cloned());
                        list.retain(|c| !this.deleted_playlists.contains(&c.browse_id));
                        this.library = Load::Ready(Rc::new(list));
                    }
                    // A failed refresh keeps the list that was there.
                    Err(_) if matches!(this.library, Load::Ready(_)) => {}
                    Err(err) => this.library = Load::Failed(err.to_string()),
                }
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
        // A page opened from the fullscreen player (an artist, a related playlist) shows at once.
        self.fullscreen = false;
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
        if folder.is_some() {
            self.settings.pinned_playlists.retain(|p| *p != playlist);
        }
        if let Some(f) = folder.and_then(|id| self.settings.folders.iter_mut().find(|f| f.id == id)) {
            f.playlists.push(playlist);
            f.open = true;
        }
        self.settings.save();
        cx.notify();
    }

    /// The sidebar's playlists outside folders and pins, in the user's order: playlists the
    /// order does not know yet (new ones) first, as the library lists them.
    fn loose_playlists<'a>(&self, list: &'a [Collection]) -> Vec<&'a Collection> {
        let s = &self.settings;
        let mut loose: Vec<&Collection> = list
            .iter()
            .filter(|c| c.browse_id != api::LIKED_SONGS_ID)
            .filter(|c| !s.pinned_playlists.contains(&c.browse_id))
            .filter(|c| !s.folders.iter().any(|f| f.playlists.contains(&c.browse_id)))
            .collect();
        let rank = |c: &&Collection| s.playlist_order.iter().position(|id| *id == c.browse_id).map_or(-1, |i| i as i64);
        loose.sort_by_key(rank);
        loose
    }

    /// Where a playlist sits in the sidebar, as the list of ids it is ordered in.
    fn playlist_group(&mut self, browse_id: &str) -> &mut Vec<String> {
        if self.settings.pinned_playlists.iter().any(|p| p == browse_id) {
            return &mut self.settings.pinned_playlists;
        }
        if let Some(ix) = self.settings.folders.iter().position(|f| f.playlists.iter().any(|p| p == browse_id)) {
            return &mut self.settings.folders[ix].playlists;
        }
        // Loose: write down the order as it shows now, so moving one keeps the others' places.
        if let Load::Ready(list) = &self.library {
            let shown: Vec<String> = self.loose_playlists(list).iter().map(|c| c.browse_id.clone()).collect();
            self.settings.playlist_order = shown;
        }
        &mut self.settings.playlist_order
    }

    /// Whether a playlist is the first and the last of its part of the sidebar.
    fn playlist_edges(&self, browse_id: &str) -> (bool, bool) {
        let s = &self.settings;
        let ids: Vec<&str> = if s.pinned_playlists.iter().any(|p| p == browse_id) {
            s.pinned_playlists.iter().map(String::as_str).collect()
        } else if let Some(f) = s.folders.iter().find(|f| f.playlists.iter().any(|p| p == browse_id)) {
            f.playlists.iter().map(String::as_str).collect()
        } else if let Load::Ready(list) = &self.library {
            self.loose_playlists(list).iter().map(|c| c.browse_id.as_str()).collect()
        } else {
            Vec::new()
        };
        (ids.first() == Some(&browse_id), ids.last() == Some(&browse_id))
    }

    /// Moves a playlist one place up (`-1`) or down (`1`) within its part of the sidebar.
    fn shift_playlist(&mut self, browse_id: String, delta: isize, cx: &mut Context<Self>) {
        let group = self.playlist_group(&browse_id);
        let Some(from) = group.iter().position(|p| *p == browse_id) else { return };
        let to = from as isize + delta;
        if to < 0 || to as usize >= group.len() {
            return;
        }
        group.swap(from, to as usize);
        self.settings.save();
        cx.notify();
    }

    /// Puts a dragged playlist right before another one, in that one's part of the sidebar.
    fn place_playlist(&mut self, dragged: String, before: String, cx: &mut Context<Self>) {
        if dragged == before {
            return;
        }
        self.settings.pinned_playlists.retain(|p| *p != dragged);
        for f in &mut self.settings.folders {
            f.playlists.retain(|p| *p != dragged);
        }
        self.settings.playlist_order.retain(|p| *p != dragged);
        let group = self.playlist_group(&before);
        group.retain(|p| *p != dragged);
        let at = group.iter().position(|p| *p == before).unwrap_or(group.len());
        group.insert(at, dragged);
        self.settings.save();
        cx.notify();
    }

    fn toggle_pin(&mut self, browse_id: String, cx: &mut Context<Self>) {
        let pinned = &mut self.settings.pinned_playlists;
        if pinned.contains(&browse_id) {
            pinned.retain(|p| *p != browse_id);
        } else {
            for f in &mut self.settings.folders {
                f.playlists.retain(|p| *p != browse_id);
            }
            self.settings.pinned_playlists.push(browse_id);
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
                self.suggestion_ix = None;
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
                        this.suggestion_ix = None;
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
        self.suggestion_ix = None;
        window.focus(&self.focus_handle, cx);
        self.navigate(Route::Search(text), cx);
    }

    /// Moves the arrow-key pick through the suggestions. Down from the last and up from
    /// the first lead back to the typed text. Returns whether the list took the key.
    fn step_suggestion(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let count = self.suggestions.len();
        if count == 0 {
            return false;
        }
        self.suggestion_ix = if !self.show_suggestions {
            // Closed with Escape: the arrow opens it again.
            None
        } else {
            match (self.suggestion_ix, down) {
                (None, true) => Some(0),
                (None, false) => Some(count - 1),
                (Some(ix), true) => (ix + 1 < count).then_some(ix + 1),
                (Some(ix), false) => ix.checked_sub(1),
            }
        };
        self.show_suggestions = true;
        cx.notify();
        true
    }

    // ---- playback --------------------------------------------------------

    /// Whether `video_id` is the song in the player, and whether it plays.
    fn tile_state(&self, video_id: &str) -> TileState {
        match self.current() {
            Some(track) if track.video_id == video_id && self.player.paused => TileState::Paused,
            Some(track) if track.video_id == video_id => TileState::Playing,
            _ => TileState::Idle,
        }
    }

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
        self.radio_pending = true;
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
        if self.playlist_picker.is_some() {
            if keystroke.key == "escape" {
                self.close_playlist_picker(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.playlist_editor.is_some() {
            if keystroke.key == "escape" {
                self.close_playlist_editor(window, cx);
                cx.stop_propagation();
            }
            return;
        }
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
                self.suggestion_ix = None;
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
        self.related_browse_id = None;
        self.related = Load::Idle;
        self._related_task = Task::ready(());
        self.load_synced_lyrics(track.clone(), cx);
        self.notify_song(&track, cx);
        self.ensure_backdrop(cx);
        self.save_session();
        if load {
            self.player.time = 0.;
            self.pause_on_load = false;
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
                this.related_browse_id = next.related_browse_id.clone();
                if this.side_panel == Some(SidePanel::Related) {
                    this.load_related(cx);
                }
                let fills_radio = this.queue_source == QueueSource::Radio
                    && this.radio_pending
                    && this.current().is_some_and(|t| t.video_id == track.video_id);
                if fills_radio {
                    this.radio_pending = false;
                    let mut queue = (*this.queue).clone();
                    let known: std::collections::HashSet<String> = queue.iter().map(|t| t.video_id.clone()).collect();
                    queue.extend(next.tracks.into_iter().filter(|t| !known.contains(&t.video_id)));
                    this.queue = Rc::new(queue);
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
                self.bridge.update(cx, |b, cx| b.set_paused(true, cx));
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

    /// Fetches the current song's "Related" tab, once per song.
    fn load_related(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.related, Load::Idle | Load::Failed(_)) {
            return;
        }
        let (Some(browse_id), Some(video_id)) = (self.related_browse_id.clone(), self.current().map(|t| t.video_id.clone())) else {
            return;
        };
        self.related = Load::Loading;
        let request = self.request(api::browse_request(&browse_id), cx);
        self._related_task = cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if this.current().map(|t| t.video_id.as_str()) != Some(video_id.as_str()) {
                    return;
                }
                this.related = match result {
                    Ok(value) => {
                        let related = api::parse_related(&value);
                        log::info!("related: {} shelves", related.shelves.len());
                        Load::Ready(Rc::new(related))
                    }
                    Err(err) => Load::Failed(err.to_string()),
                };
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    fn toggle_panel(&mut self, panel: SidePanel, cx: &mut Context<Self>) {
        self.side_panel = if self.side_panel == Some(panel) { None } else { Some(panel) };
        if self.side_panel == Some(SidePanel::Related) {
            self.load_related(cx);
        }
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
            self.show_notice(i18n::t("Zum Anlegen von Playlists bitte anmelden"), cx);
            return;
        }
        self.creating_playlist = Some(track);
        self.new_playlist_input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn open_playlist_picker(&mut self, track: Track, window: &mut Window, cx: &mut Context<Self>) {
        if !self.signed_in {
            self.show_notice(i18n::t("Zum Bearbeiten von Playlists bitte anmelden"), cx);
            return;
        }
        if !matches!(self.library, Load::Ready(_) | Load::Loading) {
            self.load_library(cx);
        }
        self.playlist_picker = Some(track);
        self.picker_scroll.set_offset(point(px(0.), px(0.)));
        self.picker_input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn close_playlist_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.playlist_picker = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The playlists a song can go into, whose name contains `query`.
    fn picker_playlists(&self, query: &str) -> Vec<Collection> {
        let Load::Ready(list) = &self.library else { return Vec::new() };
        let query = query.to_lowercase();
        list.iter()
            // Liked songs and episodes take songs by rating, not by adding.
            .filter(|c| c.playlist_id().is_some_and(|id| id != "LM" && id != "SE"))
            .filter(|c| query.is_empty() || c.title.to_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    /// The "add to playlist" dialog: the song on top, a field that filters the playlists or
    /// names a new one, and the playlists in a list of their own that scrolls.
    fn render_playlist_picker(&self, track: &Track, cx: &mut Context<Self>) -> AnyElement {
        let query = self.picker_input.read(cx).value().trim().to_string();
        let playlists = self.picker_playlists(&query);
        let loading = matches!(self.library, Load::Loading | Load::Idle);

        let row = |id: ElementId| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .h(px(52.))
                .px_2()
                .rounded_lg()
                .cursor_pointer()
                .hover(|d| d.bg(p::hover()))
        };
        let new_track = track.clone();
        let new_name = query.clone();
        let new_row = row("picker-new".into())
            .child(
                div()
                    .size(px(38.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .border_1()
                    .border_color(p::border_strong())
                    .child(Icon::new(Lucide::Plus).size_4().text_color(p::muted())),
            )
            .child(div().flex_1().min_w_0().truncate().text_sm().text_color(p::text()).child(if query.is_empty() {
                i18n::t("Neue Playlist").to_string()
            } else {
                tr!("Neue Playlist „{query}“", "New playlist “{query}”")
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if new_name.is_empty() {
                    // No name yet: the field is where it goes.
                    this.picker_input.update(cx, |state, cx| state.focus(window, cx));
                    this.show_notice(i18n::t("Gib oben einen Namen ein und drück Enter"), cx);
                } else {
                    this.creating_playlist = Some(Some(new_track.clone()));
                    this.create_playlist(new_name.clone(), cx);
                    this.close_playlist_picker(window, cx);
                }
            }));

        let rows = playlists.iter().enumerate().map(|(ix, playlist)| {
            let target = playlist.clone();
            let song = track.clone();
            row(ElementId::NamedInteger("picker-playlist".into(), ix as u64))
                .child(cover(playlist.thumbnail.clone(), 38., false))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().truncate().text_color(p::text()).child(playlist.title.clone()))
                        .when(!playlist.subtitle.is_empty(), |d| {
                            d.child(div().text_xs().truncate().text_color(p::muted()).child(playlist.subtitle.clone()))
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.add_to_playlist(target.clone(), song.clone(), cx);
                    this.close_playlist_picker(window, cx);
                }))
        });

        let list = div()
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .id("picker-list")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.picker_scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_px()
                            .px_2()
                            .pb_2()
                            .child(new_row)
                            .children(rows)
                            .when(loading, |d| d.child(div().px_2().py_3().child(logo_loader("picker-loader", px(18.)))))
                            .when(!loading && playlists.is_empty() && !query.is_empty(), |d| {
                                d.child(
                                    div()
                                        .px_2()
                                        .py_3()
                                        .text_xs()
                                        .text_color(p::faint())
                                        .child(i18n::t("Keine Playlist mit diesem Namen. Enter legt sie neu an.")),
                                )
                            }),
                    ),
            )
            .child(Scrollbar::vertical(&self.picker_scroll))
            .children(self.scroll_fades("picker", p::raised(), scroll_edges(&self.picker_scroll)));

        let dialog = div()
            .id("playlist-picker")
            .occlude()
            .flex()
            .flex_col()
            .w(px(440.))
            .h(px(540.))
            .max_h(relative(0.8))
            .rounded_xl()
            .bg(p::raised())
            .border_1()
            .border_color(p::border_strong())
            .shadow_lg()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .pl_4()
                    .pr_2()
                    .pt_4()
                    .pb_3()
                    .child(cover(track.thumbnail.clone(), 40., false))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child(i18n::t("Zu Playlist hinzufügen")))
                            .child(div().text_xs().truncate().text_color(p::muted()).child(format!("{} · {}", track.title, track.artists))),
                    )
                    .child(
                        Button::new("picker-close")
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .tooltip(i18n::t("Schließen (Esc)"))
                            .on_click(cx.listener(|this, _, window, cx| this.close_playlist_picker(window, cx))),
                    ),
            )
            .child(
                div().flex_none().px_4().pb_3().child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(36.))
                        .pl_3()
                        .pr_1p5()
                        .rounded_lg()
                        .bg(p::frame())
                        .border_1()
                        .border_color(p::border())
                        .child(Icon::new(IconName::Search).size_4().text_color(p::faint()))
                        .child(div().flex_1().min_w_0().child(Input::new(&self.picker_input).appearance(false).cleanable(true))),
                ),
            )
            .child(list);

        div()
            .id("playlist-picker-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if p::is_light() { rgba(0x2a221a40) } else { rgba(0x0000008c) })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_playlist_picker(window, cx)))
            .child(dialog)
            .with_animation("playlist-picker-in", Animation::new(Duration::from_millis(140)), |d, t| d.opacity(t))
            .into_any_element()
    }

    fn create_playlist(&mut self, title: String, cx: &mut Context<Self>) {
        let track = self.creating_playlist.take().flatten();
        let request = self.request(api::create_playlist_request(&title, track.as_ref().map(|t| t.video_id.as_str())), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result.map(|value| api::parse_created_playlist(&value)) {
                    Ok(Some(id)) => {
                        this.show_notice(tr!("Playlist „{title}“ angelegt", "Created playlist “{title}”"), cx);
                        let made = Collection {
                            browse_id: format!("VL{id}"),
                            title: title.clone(),
                            subtitle: String::new(),
                            thumbnail: track.as_ref().and_then(|t| t.thumbnail.clone()),
                            kind: CollectionKind::Playlist,
                        };
                        if let Load::Ready(list) = &this.library {
                            let mut list = (**list).clone();
                            list.insert(0, made.clone());
                            this.library = Load::Ready(Rc::new(list));
                        }
                        this.created_playlists.push(made);
                        cx.notify();
                        this.refresh_library_soon(cx);
                    }
                    Ok(None) => this.show_notice(i18n::t("YouTube Music hat keine Playlist angelegt"), cx),
                    Err(err) => this.show_notice(tr!("Anlegen fehlgeschlagen: {err}", "Could not create it: {err}"), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Loads the library again a little later, and once more after that: YouTube Music
    /// takes a moment to list a new playlist or show a new cover.
    fn refresh_library_soon(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for wait in [3, 10] {
                cx.background_executor().timer(Duration::from_secs(wait)).await;
                if this.update(cx, |this, cx| this.load_library(cx)).is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    /// Asks for a picture and makes it the cover of one of the account's playlists.
    fn pick_playlist_cover(&mut self, collection: Collection, cx: &mut Context<Self>) {
        let Some(playlist_id) = collection.playlist_id().map(str::to_string) else { return };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(i18n::t("Bild auswählen").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| this.show_notice(i18n::t("Bild wird hochgeladen …"), cx)).ok();
            let encoded = cx.background_executor().spawn(async move { playlist_cover_jpeg(&path) }).await;
            let fail = |this: &mut YtmApp, err: String, cx: &mut Context<YtmApp>| {
                log::warn!("playlist cover: {err}");
                this.show_notice(tr!("Bild ändern fehlgeschlagen: {err}", "Could not change the picture: {err}"), cx);
            };
            let base64 = match encoded {
                Ok(base64) => base64,
                Err(err) => {
                    this.update(cx, |this, cx| fail(this, format!("{err:#}"), cx)).ok();
                    return;
                }
            };
            let Ok(upload) = this.update(cx, |this, cx| this.bridge.update(cx, |b, cx| b.upload_image(api::PLAYLIST_IMAGE_UPLOAD, base64, cx))) else {
                return;
            };
            let blob = match upload.await {
                Ok(value) => value.get("encryptedBlobId").and_then(Value::as_str).map(str::to_string),
                Err(err) => {
                    this.update(cx, |this, cx| fail(this, format!("{err:#}"), cx)).ok();
                    return;
                }
            };
            let Some(blob) = blob else {
                this.update(cx, |this, cx| fail(this, i18n::t("YouTube Music hat das Bild nicht angenommen").into(), cx)).ok();
                return;
            };
            let Ok(edit) = this.update(cx, |this, cx| this.request(api::set_playlist_cover_request(&playlist_id, &blob), cx)) else {
                return;
            };
            let result = edit.await;
            this.update(cx, |this, cx| match result {
                Ok(value) if api::edit_succeeded(&value) => {
                    this.show_notice(i18n::t("Bild der Playlist geändert"), cx);
                    this.cover_changed(collection, cx);
                }
                Ok(_) => fail(this, i18n::t("YouTube Music hat die Änderung abgelehnt").into(), cx),
                Err(err) => fail(this, format!("{err:#}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Goes back to the cover YouTube Music makes from the playlist's songs.
    fn remove_playlist_cover(&mut self, collection: Collection, cx: &mut Context<Self>) {
        let Some(playlist_id) = collection.playlist_id().map(str::to_string) else { return };
        let request = self.request(api::remove_playlist_cover_request(&playlist_id), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(value) if api::edit_succeeded(&value) => {
                    this.show_notice(i18n::t("Eigenes Bild entfernt"), cx);
                    this.cover_changed(collection, cx);
                }
                Ok(_) => this.show_notice(i18n::t("YouTube Music hat die Änderung abgelehnt"), cx),
                Err(err) => this.show_notice(tr!("Bild ändern fehlgeschlagen: {err}", "Could not change the picture: {err}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Opens the dialog for one of the account's playlists; `delete` opens it at "really delete?".
    fn open_playlist_editor(&mut self, collection: Collection, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.signed_in || collection.playlist_id().is_none() {
            return;
        }
        // The open page already knows the playlist; otherwise it is fetched.
        let known = match (&self.route, &self.collection) {
            (Route::Collection(open), Load::Ready(page)) if open.browse_id == collection.browse_id => Some(page.clone()),
            _ => None,
        };
        self.playlist_editor = Some(PlaylistEditor {
            collection: collection.clone(),
            page: Load::Loading,
            privacy: api::Privacy::Private,
            confirm_delete: delete,
            busy: false,
        });
        match known {
            Some(page) => self.fill_playlist_editor(page, window, cx),
            None => {
                for input in [&self.edit_name_input, &self.edit_description_input] {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
                let request = self.request(api::browse_request(&collection.browse_id), cx);
                let browse_id = collection.browse_id.clone();
                cx.spawn_in(window, async move |this, cx| {
                    let result = request.await;
                    this.update_in(cx, |this, window, cx| {
                        if this.playlist_editor.as_ref().is_none_or(|e| e.collection.browse_id != browse_id) {
                            return;
                        }
                        match result {
                            Ok(value) => this.fill_playlist_editor(Rc::new(api::parse_collection(&value)), window, cx),
                            Err(err) => {
                                if let Some(editor) = &mut this.playlist_editor {
                                    editor.page = Load::Failed(err.to_string());
                                }
                                cx.notify();
                            }
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn fill_playlist_editor(&mut self, page: Rc<CollectionPage>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.playlist_editor else { return };
        let title = if page.title.is_empty() { editor.collection.title.clone() } else { page.title.clone() };
        editor.privacy = page.privacy.unwrap_or(api::Privacy::Private);
        editor.page = Load::Ready(page.clone());
        let confirm_delete = editor.confirm_delete;
        self.edit_name_input.update(cx, |state, cx| state.set_value(title, window, cx));
        self.edit_description_input.update(cx, |state, cx| state.set_value(page.description.clone(), window, cx));
        if !confirm_delete {
            self.edit_name_input.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    fn close_playlist_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.playlist_editor = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// The playlist the editor is for, when it is the account's own and nothing is on its way.
    fn editable_playlist(&self) -> Option<(Collection, String)> {
        let editor = self.playlist_editor.as_ref()?;
        let Load::Ready(page) = &editor.page else { return None };
        if !page.owned || editor.busy {
            return None;
        }
        Some((editor.collection.clone(), editor.collection.playlist_id()?.to_string()))
    }

    fn save_playlist_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((collection, playlist_id)) = self.editable_playlist() else { return };
        if self.playlist_editor.as_ref().is_some_and(|e| e.confirm_delete) {
            return;
        }
        let title = self.edit_name_input.read(cx).value().trim().to_string();
        if title.is_empty() {
            self.edit_name_input.update(cx, |state, cx| state.focus(window, cx));
            self.show_notice(i18n::t("Die Playlist braucht einen Namen"), cx);
            return;
        }
        let description = self.edit_description_input.read(cx).value().trim().to_string();
        let privacy = self.playlist_editor.as_ref().map_or(api::Privacy::Private, |e| e.privacy);
        if let Some(editor) = &mut self.playlist_editor {
            editor.busy = true;
        }
        let request = self.request(api::edit_playlist_request(&playlist_id, &title, &description, privacy), cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(editor) = &mut this.playlist_editor {
                    editor.busy = false;
                }
                match result {
                    Ok(value) if api::edit_succeeded(&value) => {
                        this.show_notice(i18n::t("Playlist gespeichert"), cx);
                        this.close_playlist_editor(window, cx);
                        // The new name shows at once; the library catches up after.
                        if let Load::Ready(list) = &this.library {
                            let mut list = (**list).clone();
                            for c in list.iter_mut().filter(|c| c.browse_id == collection.browse_id) {
                                c.title = title.clone();
                            }
                            this.library = Load::Ready(Rc::new(list));
                        }
                        for c in this.created_playlists.iter_mut().filter(|c| c.browse_id == collection.browse_id) {
                            c.title = title.clone();
                        }
                        if matches!(&this.route, Route::Collection(open) if open.browse_id == collection.browse_id) {
                            this.load_collection(collection.clone(), cx);
                        }
                        this.refresh_library_soon(cx);
                    }
                    Ok(_) => this.show_notice(i18n::t("YouTube Music hat die Änderung abgelehnt"), cx),
                    Err(err) => this.show_notice(tr!("Speichern fehlgeschlagen: {err}", "Could not save it: {err}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((collection, playlist_id)) = self.editable_playlist() else { return };
        if let Some(editor) = &mut self.playlist_editor {
            editor.busy = true;
        }
        let request = self.request(api::delete_playlist_request(&playlist_id), cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                if let Some(editor) = &mut this.playlist_editor {
                    editor.busy = false;
                }
                match result {
                    Ok(_) => {
                        this.show_notice(tr!("Playlist „{}“ gelöscht", "Deleted playlist “{}”", collection.title), cx);
                        this.close_playlist_editor(window, cx);
                        let id = collection.browse_id.clone();
                        this.deleted_playlists.insert(id.clone());
                        this.created_playlists.retain(|c| c.browse_id != id);
                        if let Load::Ready(list) = &this.library {
                            let list = list.iter().filter(|c| c.browse_id != id).cloned().collect();
                            this.library = Load::Ready(Rc::new(list));
                        }
                        for folder in &mut this.settings.folders {
                            folder.playlists.retain(|p| *p != id);
                        }
                        this.settings.save();
                        // Its page is gone too.
                        if matches!(&this.route, Route::Collection(open) if open.browse_id == id) {
                            if this.back_stack.is_empty() {
                                this.navigate(Route::Home, cx);
                            } else {
                                this.go_back(cx);
                            }
                            this.forward_stack.retain(|r| !matches!(r, Route::Collection(c) if c.browse_id == id));
                        }
                        this.refresh_library_soon(cx);
                    }
                    Err(err) => this.show_notice(tr!("Löschen fehlgeschlagen: {err}", "Could not delete it: {err}"), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_playlist_editor(&self, editor: &PlaylistEditor, cx: &mut Context<Self>) -> AnyElement {
        let owned = matches!(&editor.page, Load::Ready(page) if page.owned);
        let field = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(div().text_xs().text_color(p::muted()).child(label))
                .child(Input::new(input).disabled(!owned || editor.busy))
        };
        let body = match &editor.page {
            Load::Failed(err) => div().text_sm().text_color(p::muted()).child(err.clone()).into_any_element(),
            Load::Ready(_) if !owned => div()
                .text_sm()
                .text_color(p::muted())
                .child(i18n::t("Nur deine eigenen Playlists lassen sich bearbeiten oder löschen."))
                .into_any_element(),
            Load::Ready(_) if editor.confirm_delete => div()
                .text_sm()
                .line_height(rems(1.5))
                .text_color(p::muted())
                .child(tr!(
                    "„{}“ wird bei YouTube Music gelöscht, auf allen Geräten. Das lässt sich nicht rückgängig machen.",
                    "“{}” will be deleted from YouTube Music, on every device. This cannot be undone.",
                    editor.collection.title
                ))
                .into_any_element(),
            Load::Ready(_) => {
                let privacy = |choice: api::Privacy, label: &'static str| {
                    segment(SharedString::from(format!("privacy-{}", choice.as_str())), label, editor.privacy == choice)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = &mut this.playlist_editor {
                                editor.privacy = choice;
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(field(i18n::t("Name"), &self.edit_name_input))
                    .child(field(i18n::t("Beschreibung"), &self.edit_description_input))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(div().text_xs().text_color(p::muted()).child(i18n::t("Sichtbarkeit")))
                            .child(div().flex().child(segmented([
                                privacy(api::Privacy::Private, i18n::t("Privat")),
                                privacy(api::Privacy::Unlisted, i18n::t("Nicht gelistet")),
                                privacy(api::Privacy::Public, i18n::t("Öffentlich")),
                            ]))),
                    )
                    .into_any_element()
            }
            _ => div().flex().justify_center().py_6().child(logo_loader("editor-loader", px(28.))).into_any_element(),
        };

        let actions = if editor.confirm_delete {
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("editor-cancel-delete")
                        .ghost()
                        .small()
                        .label(i18n::t("Abbrechen"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_playlist_editor(window, cx))),
                )
                .child(
                    Button::new("editor-delete")
                        .danger()
                        .small()
                        .icon(Icon::new(Lucide::Trash))
                        .label(i18n::t("Löschen"))
                        .disabled(!owned || editor.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.delete_playlist(window, cx))),
                )
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("editor-ask-delete")
                        .ghost()
                        .small()
                        .icon(Icon::new(Lucide::Trash))
                        .label(i18n::t("Löschen …"))
                        .disabled(!owned || editor.busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(editor) = &mut this.playlist_editor {
                                editor.confirm_delete = true;
                            }
                            cx.notify();
                        })),
                )
                .child(div().flex_1())
                .child(
                    Button::new("editor-cancel")
                        .ghost()
                        .small()
                        .label(i18n::t("Abbrechen"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_playlist_editor(window, cx))),
                )
                .child(
                    Button::new("editor-save")
                        .primary()
                        .small()
                        .label(i18n::t("Speichern"))
                        .disabled(!owned || editor.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.save_playlist_edit(window, cx))),
                )
        };

        let dialog = div()
            .id("playlist-editor")
            .occlude()
            .flex()
            .flex_col()
            .gap_5()
            .w(px(440.))
            .max_w(relative(0.9))
            .p_5()
            .rounded_xl()
            .bg(p::raised())
            .border_1()
            .border_color(p::border_strong())
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(cover(editor.collection.thumbnail.clone(), 40., false))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child(if editor.confirm_delete {
                                i18n::t("Playlist löschen?")
                            } else {
                                i18n::t("Playlist bearbeiten")
                            }))
                            .child(div().text_xs().truncate().text_color(p::muted()).child(editor.collection.title.clone())),
                    ),
            )
            .child(body)
            .child(actions);

        div()
            .id("playlist-editor-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(if p::is_light() { rgba(0x2a221a40) } else { rgba(0x0000008c) })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_playlist_editor(window, cx)))
            .child(dialog)
            .with_animation("playlist-editor-in", Animation::new(Duration::from_millis(140)), |d, t| d.opacity(t))
            .into_any_element()
    }

    /// Shows a playlist's new cover: on its page, if it is open, and in the sidebar.
    fn cover_changed(&mut self, collection: Collection, cx: &mut Context<Self>) {
        if self.route == Route::Collection(collection.clone()) {
            self.load_collection(collection, cx);
        }
        self.refresh_library_soon(cx);
    }

    /// Checks GitHub now and then every six hours. A check asked for by hand shows its errors.
    fn watch_for_updates(&mut self, by_hand: bool, cx: &mut Context<Self>) {
        if matches!(self.update, UpdateState::Installing(_) | UpdateState::Ready(_)) {
            return;
        }
        self.update_checking = true;
        self.update_error = None;
        cx.notify();
        let mut show_errors = by_hand;
        self._update_task = cx.spawn(async move |this, cx| loop {
            let result = cx.background_executor().spawn(async { updater::check() }).await;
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
        let download = {
            let release = release.clone();
            cx.background_executor().spawn(async move { updater::download(release, progress) })
        };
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
            let result = download.await;
            this.update(cx, |this, cx| {
                this.update = match result {
                    Ok(downloaded) => {
                        log::info!("downloaded and verified {}", release.version);
                        this.update_payload = Some(downloaded);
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

    /// Installs the downloaded update and starts the new version. Everything worth keeping
    /// is saved first: on Windows the installer ends this process on its own.
    fn restart_after_update(&mut self, cx: &mut Context<Self>) {
        let Some(downloaded) = self.update_payload.clone() else { return };
        self.save_session();
        self.settings.save();
        match updater::install_and_restart(&downloaded) {
            Ok(()) => cx.quit(),
            Err(err) => self.show_notice(tr!("Neustart fehlgeschlagen: {err}", "Restart failed: {err}"), cx),
        }
    }

    /// A quiet line in the sidebar while a new version is out; the details are in Settings.
    /// Settings, at the part about versions and updates.
    fn open_version_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Version;
        self.navigate(Route::Settings, cx);
        cx.notify();
    }

    /// A button beside the account in the title bar while an update waits.
    fn render_update_badge(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tip = match &self.update {
            UpdateState::Available(release) => tr!("Version {} ist da", "Version {} is out", release.version),
            UpdateState::Installing(release) => tr!("Version {} wird geladen …", "Downloading version {} …", release.version),
            UpdateState::Ready(release) => tr!("Version {} · neu starten", "Version {} · restart", release.version),
            UpdateState::Idle | UpdateState::Failed(_) => return None,
        };
        Some(
            Button::new("title-update")
                .ghost()
                .small()
                .icon(Icon::new(Lucide::CircleArrowUp).text_color(p::accent()))
                .tooltip(tip)
                .on_click(cx.listener(|this, _, _, cx| this.open_version_settings(cx)))
                .into_any_element(),
        )
    }

    fn render_update_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (text, busy) = match &self.update {
            UpdateState::Idle => return None,
            UpdateState::Available(release) => (tr!("Version {} ist da", "Version {} is out", release.version), false),
            UpdateState::Installing(release) => (tr!("Version {} wird geladen …", "Downloading version {} …", release.version), true),
            UpdateState::Ready(release) => (tr!("Version {} · neu starten", "Version {} · restart", release.version), false),
            UpdateState::Failed(_) => (i18n::t("Update fehlgeschlagen").into(), false),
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
                .on_click(cx.listener(|this, _, _, cx| this.open_version_settings(cx)))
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

    /// A slim bar, filled in the text color at rest so it stays calm. Under the mouse (and
    /// while dragging) it swells a little, the fill takes the accent and a round knob grows
    /// out of its end, all in one short ease. Click or drag anywhere on it to set it.
    fn render_bar(
        &self,
        id: &'static str,
        fraction: f32,
        bounds: Rc<Cell<Bounds<Pixels>>>,
        drag: BarDrag,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        const HEIGHT: f32 = 20.;
        const REST: f32 = 4.;
        const LIFT: f32 = 6.;
        const KNOB: f32 = 12.;
        let lifted = enabled && (self.drag == Some(drag) || self.bar_hover == Some(drag));
        let fraction = fraction.clamp(0., 1.);
        let fill = if !enabled {
            p::faint()
        } else if lifted {
            p::accent()
        } else {
            p::text()
        };
        let knob_color = if p::is_light() { rgb(0xffffff) } else { p::text() };

        // `k` runs from 0 (at rest) to 1 (lifted).
        let track = move |k: f32| {
            div()
                .w_full()
                .h(px(REST + (LIFT - REST) * k))
                .rounded_full()
                .overflow_hidden()
                .bg(p::track())
                .child(div().h_full().w(relative(fraction)).rounded_full().bg(fill))
        };
        let knob = move |k: f32| {
            let size = KNOB * k;
            div()
                .absolute()
                .top(px((HEIGHT - size) / 2.))
                .left(relative(fraction))
                .ml(px(-size / 2.))
                .size(px(size))
                .rounded_full()
                .bg(knob_color)
                .when(p::is_light(), |d| d.border_1().border_color(p::border_strong()))
                .shadow_md()
        };
        let animated = lifted || self.bar_animate;
        let ease = |key: &str| {
            (
                ElementId::Name(format!("{id}-{key}-{lifted}").into()),
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
            )
        };
        let level = move |t: f32| if lifted { t } else { 1. - t };
        let track = if animated {
            let (key, animation) = ease("track");
            div().w_full().with_animation(key, animation, move |d, t| d.child(track(level(t)))).into_any_element()
        } else {
            track(0.).into_any_element()
        };

        div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .h(px(HEIGHT))
            .w_full()
            .when(enabled, |d| d.cursor_pointer())
            .child(
                canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(div().flex().items_center().w_full().h(px(LIFT)).child(track))
            .when(enabled && animated, |d| {
                let (key, animation) = ease("knob");
                d.child(div().absolute().top_0().left_0().size_full().with_animation(key, animation, move |d, t| d.child(knob(level(t)))))
            })
            .when(enabled, |d| {
                d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered {
                        this.bar_hover = Some(drag);
                        this.bar_animate = true;
                    } else if this.bar_hover == Some(drag) {
                        this.bar_hover = None;
                    }
                    cx.notify();
                }))
                .on_mouse_down(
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
            let current = self.current().map(|t| t.video_id.clone());
            let loading = self.play_requested.as_ref().is_some_and(|(id, _)| Some(id) == current.as_ref());
            if loading && !self.pause_on_load {
                // The requested song is still on its way: pause instead of starting it over.
                self.pause_on_load = true;
                self.player.paused = true;
                self.bridge.update(cx, |b, cx| b.set_paused(true, cx));
                cx.notify();
                return;
            }
            // The page holds no song or another one (restored session, or it changed while
            // paused): load the app's song instead of resuming whatever the page has.
            self.play_current(cx);
            return;
        }
        self.pause_on_load = false;
        // Send the state the user sees and wants, not a flip: the page may differ for a moment.
        let paused = !self.player.paused;
        self.player.paused = paused;
        self.bridge.update(cx, |b, cx| b.set_paused(paused, cx));
        cx.notify();
    }

    /// The song that may follow the current one when the page moves on by itself: `"*"` for
    /// any (YouTube Music's autoplay after the queue), `None` for none. The page stops any
    /// other song at once, so its own queue never plays for a moment between two songs.
    fn allowed_next(&self) -> Option<String> {
        let index = self.queue_index?;
        let current = self.queue.get(index)?;
        if self.settings.repeat == Repeat::One {
            return Some(current.video_id.clone());
        }
        if let Some(next) = self.queue.get(index + 1) {
            return Some(next.video_id.clone());
        }
        if self.settings.repeat == Repeat::All {
            return self.queue.first().map(|t| t.video_id.clone());
        }
        self.settings.autoplay.then(|| "*".to_string())
    }

    fn send_allowed_next(&mut self, cx: &mut Context<Self>) {
        let next = self.allowed_next();
        if self.next_sent.as_ref() != Some(&next) {
            self.bridge.update(cx, |b, cx| b.set_next(next.as_deref(), cx));
            self.next_sent = Some(next);
        }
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

    /// Puts a song in the queue: right after the current one (`next`) or at the end. With
    /// shuffle on, the original order gets it too, so it survives turning shuffle off.
    fn add_to_queue(&mut self, track: Track, next: bool, cx: &mut Context<Self>) {
        let mut queue = (*self.queue).clone();
        let at = if next { self.queue_index.map_or(queue.len(), |i| i + 1) } else { queue.len() };
        queue.insert(at.min(queue.len()), track.clone());
        if let Some(original) = self.unshuffled.take() {
            let mut original = (*original).clone();
            let current = self.current().map(|t| t.video_id.clone());
            let after = current
                .and_then(|id| original.iter().position(|t| t.video_id == id))
                .map_or(original.len(), |i| i + 1);
            original.insert(if next { after } else { original.len() }, track);
            self.unshuffled = Some(Rc::new(original));
        }
        let was_empty = self.queue_index.is_none();
        self.queue = Rc::new(queue);
        if was_empty {
            self.queue_index = Some(0);
            self.queue_source = QueueSource::List { playlist_id: None };
            self.play_current(cx);
        }
        self.show_notice(if next { i18n::t("Als Nächstes eingereiht") } else { i18n::t("Zur Warteschlange hinzugefügt") }, cx);
        cx.notify();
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
            self.show_notice(i18n::t("Zum Bewerten bitte anmelden"), cx);
            return;
        }
        let is_current = self.current().is_some_and(|t| t.video_id == track.video_id);
        if is_current {
            self.like = Some(status);
        }
        let request = self.request(api::rate_request(&track.video_id, status), cx);
        cx.spawn(async move |this, cx| {
            if let Err(err) = request.await {
                this.update(cx, |this, cx| this.show_notice(tr!("Bewerten fehlgeschlagen: {err}", "Rating failed: {err}"), cx)).ok();
            }
        })
        .detach();
        let notice = match status {
            LikeStatus::Like => i18n::t("Gefällt dir – steht jetzt in deinen Lieblingssongs"),
            LikeStatus::Dislike => i18n::t("Gefällt dir nicht – kommt seltener"),
            LikeStatus::Indifferent => i18n::t("Bewertung entfernt"),
        };
        self.show_notice(notice, cx);
        if is_current && status == LikeStatus::Dislike {
            self.next(cx);
        }
        cx.notify();
    }

    fn copy_link(&mut self, url: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(url));
        self.show_notice(i18n::t("Link kopiert"), cx);
    }

    fn add_to_playlist(&mut self, playlist: Collection, track: Track, cx: &mut Context<Self>) {
        let Some(playlist_id) = playlist.playlist_id().map(str::to_string) else { return };
        let request = self.request(api::add_to_playlist_request(&playlist_id, &track.video_id), cx);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.show_notice(tr!("Zu „{}“ hinzugefügt", "Added to “{}”", playlist.title), cx),
                Err(err) => this.show_notice(tr!("Hinzufügen fehlgeschlagen: {err}", "Could not add it: {err}"), cx),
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
                    this.show_notice(i18n::t("Aus der Playlist entfernt"), cx);
                }
                Err(err) => this.show_notice(tr!("Entfernen fehlgeschlagen: {err}", "Could not remove it: {err}"), cx),
            })
            .ok();
        })
        .detach();
    }

    // ---- rendering -------------------------------------------------------

    /// How much wider the content would be with no side panel open and the sidebar expanded.
    /// Tiles are sized for that width, so opening or closing a panel or collapsing the
    /// sidebar does not resize every card: the carousels show more or fewer of them instead.
    fn width_slack(&self) -> f32 {
        let panel = if self.side_panel.is_some() && self.overlay.is_none() && self.current().is_some() {
            SIDE_PANEL_WIDTH + 8.
        } else {
            0.
        };
        let expanded = SidebarMetrics::of(self.settings.sidebar_size).width;
        panel - (expanded - self.sidebar_width())
    }

    fn sidebar_width(&self) -> f32 {
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        // Collapsed: the card's padding and the row's on each side of the cover.
        if self.settings.sidebar_collapsed { m.cover + 2. * SIDEBAR_INSET } else { m.width }
    }

    /// One playlist in the sidebar: cover and name, or the cover alone when collapsed.
    fn render_sidebar_playlist(&self, playlist: &Collection, in_folder: Option<u64>, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = self.settings.sidebar_collapsed;
        let active = matches!(&self.route, Route::Collection(c) if c.browse_id == playlist.browse_id);
        let target = playlist.clone();
        let playlist_target = playlist.clone();
        let dragged = DraggedPlaylist { browse_id: playlist.browse_id.clone(), title: playlist.title.clone() };
        let title = playlist.title.clone();
        let folders: Vec<(u64, String)> = self.settings.folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let browse_id = playlist.browse_id.clone();
        let this = cx.entity().downgrade();
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        let pinned = self.settings.pinned_playlists.contains(&playlist.browse_id);
        let (first, last) = self.playlist_edges(&playlist.browse_id);
        let drop_before = playlist.browse_id.clone();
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
            .px_1p5()
            .when(!collapsed && in_folder.is_some(), |d| d.pl_5())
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
                .when(pinned, |d| d.child(Icon::new(Lucide::Pin).size_3().flex_none().mr_1().text_color(p::faint())))
            })
            .when(collapsed, |d| {
                let subtitle = playlist.subtitle.replace(" • ", " · ");
                let detail = if subtitle.is_empty() {
                    i18n::t("Playlist").to_string()
                } else if subtitle.contains("Playlist") {
                    subtitle
                } else {
                    tr!("Playlist · {subtitle}", "Playlist · {subtitle}")
                };
                let folder = in_folder
                    .and_then(|id| self.settings.folders.iter().find(|f| f.id == id))
                    .map(|f| tr!("Im Ordner „{}“", "In the folder “{}”", f.name));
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
            // Dropped on another playlist, it takes that one's place, in its part of the sidebar.
            .drag_over::<DraggedPlaylist>(|style, _, _, _| style.border_t_2().border_color(p::accent()))
            .on_drop(cx.listener(move |this, dragged: &DraggedPlaylist, _, cx| {
                this.place_playlist(dragged.browse_id.clone(), drop_before.clone(), cx)
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
            .context_menu(move |menu, window, cx| {
                let this = this.clone();
                let browse_id = browse_id.clone();
                let folders = folders.clone();
                let (edit_this, delete_this) = (this.clone(), this.clone());
                let (edit_target, delete_target) = (playlist_target.clone(), playlist_target.clone());
                let (pin_this, up_this, down_this) = (this.clone(), this.clone(), this.clone());
                let (pin_id, up_id, down_id) = (browse_id.clone(), browse_id.clone(), browse_id.clone());
                let menu = menu
                    .item(
                        PopupMenuItem::new(if pinned { i18n::t("Lösen") } else { i18n::t("Anheften") })
                            .icon(Icon::new(if pinned { Lucide::PinOff } else { Lucide::Pin }))
                            .on_click(move |_, _, cx| {
                                pin_this.update(cx, |this, cx| this.toggle_pin(pin_id.clone(), cx)).ok();
                            }),
                    )
                    .item(PopupMenuItem::new(i18n::t("Nach oben")).icon(Icon::new(Lucide::ArrowUp)).disabled(first).on_click(
                        move |_, _, cx| {
                            up_this.update(cx, |this, cx| this.shift_playlist(up_id.clone(), -1, cx)).ok();
                        },
                    ))
                    .item(PopupMenuItem::new(i18n::t("Nach unten")).icon(Icon::new(Lucide::ArrowDown)).disabled(last).on_click(
                        move |_, _, cx| {
                            down_this.update(cx, |this, cx| this.shift_playlist(down_id.clone(), 1, cx)).ok();
                        },
                    ))
                    .separator()
                    .item(PopupMenuItem::new(i18n::t("Bearbeiten …")).icon(Icon::new(Lucide::Pencil)).on_click(move |_, window, cx| {
                        edit_this.update(cx, |this, cx| this.open_playlist_editor(edit_target.clone(), false, window, cx)).ok();
                    }))
                    .item(PopupMenuItem::new(i18n::t("Löschen …")).icon(Icon::new(Lucide::Trash)).on_click(move |_, window, cx| {
                        delete_this.update(cx, |this, cx| this.open_playlist_editor(delete_target.clone(), true, window, cx)).ok();
                    }))
                    .separator();
                menu.submenu_with_icon(Some(Icon::new(Lucide::FolderInput)), i18n::t("In Ordner verschieben"), window, cx, move |mut sub, _, _| {
                    let (t, id) = (this.clone(), browse_id.clone());
                    sub = sub.item(PopupMenuItem::new(i18n::t("Neuer Ordner …")).icon(Icon::new(Lucide::FolderPlus)).on_click(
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
                        sub = sub.separator().item(PopupMenuItem::new(i18n::t("Aus dem Ordner nehmen")).icon(Icon::new(Lucide::X)).on_click(move |_, _, cx| {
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
            .px_1p5()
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
                                .child(if count == 1 { i18n::t("1 Playlist").to_string() } else { tr!("{count} Playlists", "{count} playlists") }),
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
                    extra.push(tr!("und {} weitere", "and {} more", names.len() - SHOWN));
                }
                let tip = SidebarTip {
                    thumbnail: None,
                    folder: true,
                    title: name.clone(),
                    detail: if count == 1 { i18n::t("Ordner · 1 Playlist").to_string() } else { tr!("Ordner · {count} Playlists", "Folder · {count} playlists") },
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
                menu.item(PopupMenuItem::new(i18n::t("Umbenennen")).icon(Icon::new(Lucide::Pencil)).on_click(move |_, window, cx| {
                    rename.update(cx, |this, cx| this.start_rename_folder(id, window, cx)).ok();
                }))
                .item(PopupMenuItem::new(i18n::t("Ordner löschen")).icon(Icon::new(Lucide::Trash)).on_click(move |_, _, cx| {
                    delete.update(cx, |this, cx| this.delete_folder(id, cx)).ok();
                }))
            })
            .into_any_element()
    }

    /// The sidebar's own button, top left in the sidebar: it stays in the same place whether
    /// the sidebar is open or not.
    fn render_collapse_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = self.settings.sidebar_collapsed;
        let hint = if collapsed { i18n::t("Seitenleiste ausklappen (Strg+B)") } else { i18n::t("Seitenleiste einklappen (Strg+B)") };
        div()
            .id("collapse-toggle")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(SIDEBAR_TOGGLE))
            .rounded(px(6.))
            .cursor_pointer()
            .text_color(p::muted())
            .hover(|d| d.bg(p::hover()).text_color(p::text()))
            .child(Icon::new(if collapsed { IconName::PanelLeftOpen } else { IconName::PanelLeftClose }).size_4())
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
            .into_any_element()
    }

    /// Lieblingssongs and Verlauf, pinned on top of the playlists with a tile of their own.
    fn render_sidebar_pinned(
        &self,
        id: &'static str,
        icon: Lucide,
        title: &'static str,
        subtitle: &'static str,
        collection: Collection,
        accent: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed = self.settings.sidebar_collapsed;
        let m = SidebarMetrics::of(self.settings.sidebar_size);
        let route = Route::Collection(collection);
        let active = self.route == route;
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .h(px(m.row_height))
            .rounded_md()
            .cursor_pointer()
            .when(active, |d| d.bg(p::active()))
            .hover(|d| d.bg(p::hover()))
            .px_1p5()
            .child(
                div()
                    .size(px(m.cover))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px((m.cover / 10.).clamp(3., 8.)))
                    .bg(if accent { p::accent_soft() } else { p::active() })
                    .child(Icon::new(icon).size(px(m.icon)).text_color(if accent { p::accent() } else { p::muted() })),
            )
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
                                .child(title),
                        )
                        .child(div().text_size(px(m.sub_text)).truncate().text_color(p::faint()).child(subtitle)),
                )
            })
            .when(collapsed, |d| d.tooltip(move |window, cx| Tooltip::new(title).build(window, cx)))
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(route.clone(), cx)))
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let collapsed = self.settings.sidebar_collapsed;
        let m = SidebarMetrics::of(self.settings.sidebar_size);

        let mut rows: Vec<AnyElement> = Vec::new();
        if self.signed_in {
            rows.push(self.render_sidebar_pinned("pinned-liked", Lucide::Heart, i18n::t("Lieblingssongs"), i18n::t("Was dir gefällt"), liked_songs(), true, cx));
            rows.push(self.render_sidebar_pinned("pinned-history", Lucide::Clock, i18n::t("Verlauf"), i18n::t("Zuletzt gehört"), history(), false, cx));
        }
        match &self.library {
            Load::Ready(list) => {
                let by_id: HashMap<&str, &Collection> = list.iter().map(|c| (c.browse_id.as_str(), c)).collect();
                for id in &self.settings.pinned_playlists {
                    if let Some(playlist) = by_id.get(id.as_str()) {
                        rows.push(self.render_sidebar_playlist(playlist, None, cx));
                    }
                }
                for folder in &self.settings.folders {
                    let inside: Vec<&Collection> = folder.playlists.iter().filter_map(|id| by_id.get(id.as_str()).copied()).collect();
                    rows.push(self.render_sidebar_folder(folder, inside.iter().map(|c| c.title.clone()).collect(), cx));
                    if folder.open {
                        for playlist in inside {
                            rows.push(self.render_sidebar_playlist(playlist, Some(folder.id), cx));
                        }
                    }
                }
                // Liked songs are pinned on top already.
                for playlist in self.loose_playlists(list) {
                    rows.push(self.render_sidebar_playlist(playlist, None, cx));
                }
            }
            Load::Loading => rows.push(div().px_2p5().py_2().child(logo_loader("sidebar-loader", px(18.))).into_any_element()),
            _ => {}
        }

        let this = cx.entity().downgrade();
        // A fixed square with the icon as its only child, so the plus sits in the middle.
        let new_menu = Button::new("new-in-sidebar")
            .ghost()
            .size(px(SIDEBAR_TOGGLE))
            .p_0()
            .child(Icon::new(IconName::Plus).size_4())
            .tooltip(i18n::t("Neue Playlist oder neuer Ordner"))
            .dropdown_menu(move |menu, _, _| {
                let (playlist, folder) = (this.clone(), this.clone());
                menu.item(PopupMenuItem::new(i18n::t("Neue Playlist")).icon(Icon::new(Lucide::ListPlus)).on_click(move |_, window, cx| {
                    playlist
                        .update(cx, |this, cx| {
                            this.settings.sidebar_collapsed = false;
                            this.start_new_playlist(None, window, cx)
                        })
                        .ok();
                }))
                .item(PopupMenuItem::new(i18n::t("Neuer Ordner")).icon(Icon::new(Lucide::FolderPlus)).on_click(move |_, window, cx| {
                    folder.update(cx, |this, cx| this.start_new_folder(None, window, cx)).ok();
                }))
            });
        let library_active = self.route == Route::Library;

        div()
            .relative()
            .flex()
            .flex_col()
            .w(px(self.sidebar_width()))
            .h_full()
            .flex_none()
            .rounded(px(CARD_RADIUS))
            .overflow_hidden()
            .bg(p::panel())
            .child(
                div()
                    .id("sidebar-header")
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .h(px(52.))
                    // The toggle's middle lines up with the covers' middle, open or not.
                    .pl(px(SIDEBAR_INSET + m.cover / 2. - SIDEBAR_TOGGLE / 2.))
                    .pr_2()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .child(self.render_collapse_toggle(cx))
                            .when(!collapsed, |d| {
                                // "Bibliothek" starts where the titles below start.
                                let toggle_end = SIDEBAR_INSET + m.cover / 2. + SIDEBAR_TOGGLE / 2.;
                                let titles = SIDEBAR_INSET + m.cover + 12.;
                                d.child(
                                    div()
                                        .id("sidebar-library")
                                        .ml(px(titles - toggle_end - 6.))
                                        .px_1p5()
                                        .py_1()
                                        .rounded_md()
                                        .cursor_pointer()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if library_active { p::text() } else { p::muted() })
                                        .hover(|d| d.text_color(p::text()))
                                        .child(i18n::t("Bibliothek"))
                                        .tooltip(|window, cx| Tooltip::new(i18n::t("Ganze Bibliothek öffnen")).build(window, cx))
                                        .on_click(cx.listener(|this, _, _, cx| this.navigate(Route::Library, cx))),
                                )
                            }),
                    )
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
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("sidebar-playlists")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.sidebar_scroll)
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
                                                .child(i18n::t("Melde dich oben rechts an, um deine Playlists zu sehen.")),
                                        )
                                    }),
                            ),
                    )
                    .child(Scrollbar::vertical(&self.sidebar_scroll))
                    .children(self.scroll_fades("sidebar", p::panel(), scroll_edges(&self.sidebar_scroll))),
            )
            .when(!collapsed, |d| d.children(self.render_update_line(cx)))
            .children(card_corners())
    }

    /// The account in the title bar: the photo with a menu when signed in, otherwise a sign-in button.    /// The account in the title bar: the photo with a menu when signed in, otherwise a sign-in button.
    fn render_account_button(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.signed_in {
            let this = cx.entity().downgrade();
            let page_ready = self.page_ready;
            return Button::new("title-sign-in")
                .ghost()
                .small()
                .icon(Icon::new(Lucide::CircleUserRound))
                .label(i18n::t("Anmelden"))
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    let (sign_in, settings) = (this.clone(), this.clone());
                    menu.min_w(px(220.))
                        .item(
                            PopupMenuItem::new(i18n::t("Mit Google anmelden"))
                                .icon(Icon::new(Lucide::LogIn))
                                .disabled(!page_ready)
                                .on_click(move |_, _, cx| {
                                    sign_in.update(cx, |this, cx| this.sign_in(cx)).ok();
                                }),
                        )
                        .separator()
                        .item(PopupMenuItem::new(i18n::t("Einstellungen")).icon(Icon::new(Lucide::Settings)).on_click(move |_, _, cx| {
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
            .tooltip(if account.name.is_empty() { i18n::t("Google-Konto").to_string() } else { account.name.clone() })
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
                    .item(PopupMenuItem::new(i18n::t("Google-Konto verwalten")).icon(Icon::new(Lucide::CircleUserRound)).on_click(|_, _, cx| cx.open_url("https://myaccount.google.com")))
                    .item(PopupMenuItem::new(i18n::t("Einstellungen")).icon(Icon::new(Lucide::Settings)).on_click(move |_, _, cx| {
                        settings.update(cx, |this, cx| this.navigate(Route::Settings, cx)).ok();
                    }))
                    .separator()
                    .item(PopupMenuItem::new(i18n::t("Abmelden")).icon(Icon::new(Lucide::LogOut)).on_click(move |_, _, cx| {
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
                        let picked = self.suggestion_ix == Some(ix);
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
                            .when(picked, |d| d.bg(p::hover()))
                            .hover(|d| d.bg(p::hover()))
                            .child(Icon::new(IconName::Search).size_3p5().text_color(p::faint()))
                            .child(div().flex_1().min_w_0().truncate().child(text.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| this.pick_suggestion(value.clone(), window, cx)))
                    }))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.show_suggestions = false;
                        this.suggestion_ix = None;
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
                    .h(px(38.))
                    .pl_3()
                    .pr_1()
                    .rounded_full()
                    .bg(if focused { p::raised() } else { p::control() })
                    .border_1()
                    .border_color(if focused { p::border_strong() } else if p::is_light() { p::border() } else { rgba(0x00000000) })
                    .hover(|d| d.border_color(p::border_strong()))
                    .cursor_text()
                    .child(Icon::new(IconName::Search).size_4().text_color(if focused { p::muted() } else { p::faint() }))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.search_input).appearance(false).cleanable(true)))
                    .when(empty_query && !focused, |d| d.child(kbd("Ctrl K")))
                    // Entdecken sits at the end of the search, the way a browse button does.
                    .child(div().w_px().h(px(18.)).mx_1().bg(p::border_strong()))
                    .child({
                        let active = self.route == Route::Explore;
                        div()
                            .id("title-explore")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(30.))
                            .rounded_full()
                            .cursor_pointer()
                            .text_color(if active { p::accent() } else { p::muted() })
                            .hover(|d| d.bg(p::hover()).text_color(p::text()))
                            .child(Icon::new(Lucide::Compass).size_4())
                            .tooltip(|window, cx| Tooltip::new(i18n::t("Entdecken")).build(window, cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.navigate(Route::Explore, cx);
                            }))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.search_input.update(cx, |state, cx| state.focus(window, cx));
                    }))
                    // Up, Down and Enter reach the suggestions before the input, which would
                    // only move its cursor.
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        if this.step_suggestion(true, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        if this.step_suggestion(false, cx) {
                            cx.stop_propagation();
                        }
                    }))
                    .capture_action(cx.listener(|this, _: &Enter, window, cx| {
                        let picked = this.suggestion_ix.filter(|_| this.show_suggestions).and_then(|ix| this.suggestions.get(ix).cloned());
                        if let Some(text) = picked {
                            cx.stop_propagation();
                            this.pick_suggestion(text, window, cx);
                        }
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
                    .child(title_button("back", IconName::ArrowLeft, !self.back_stack.is_empty(), i18n::t("Zurück (Alt+←)"))
                        .on_click(cx.listener(|this, _, _, cx| this.go_back(cx))))
                    .child(title_button("forward", IconName::ArrowRight, !self.forward_stack.is_empty(), i18n::t("Vorwärts (Alt+→)"))
                        .on_click(cx.listener(|this, _, _, cx| this.go_forward(cx))))),
            )
            .child(
                div()
                    .id("title-search")
                    .occlude()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w(px(580.))
                    .min_w(px(280.))
                    .flex_shrink(1.)
                    .mx_3()
                    .child({
                        let home = self.route == Route::Home;
                        div()
                            .id("title-home")
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(38.))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(p::control())
                            .border_1()
                            .border_color(if p::is_light() { p::border() } else { rgba(0x00000000) })
                            .text_color(if home { p::text() } else { p::muted() })
                            .hover(|d| d.text_color(p::text()).border_color(p::border_strong()))
                            .child(Icon::new(Lucide::House).size(px(18.)).when(home, |i| i.text_color(p::accent())))
                            .tooltip(|window, cx| Tooltip::new(i18n::t("Start")).build(window, cx))
                            .on_click(cx.listener(|this, _, _, cx| this.navigate(Route::Home, cx)))
                    })
                    .child(div().flex_1().min_w_0().child(search)),
            )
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
                            .gap_1()
                            .mr_2()
                            .children(self.render_update_badge(cx))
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
                    .child(div().text_sm().text_color(p::muted()).child(i18n::t("Verbinde mit YouTube Music …"))),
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
            Overlay::Login => i18n::t("Melde dich mit deinem Google-Konto an. Danach geht es automatisch weiter."),
            Overlay::Consent => i18n::t("YouTube braucht hier einmal deine Auswahl, danach lädt die Musik."),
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
                                .label(i18n::t("Abbrechen"))
                                .on_click(cx.listener(|this, _, _, cx| this.close_overlay(cx))),
                        )
                    }),
            )
            .child(div().flex_1().min_h_0().child(self.bridge.read(cx).webview().clone()))
    }

    fn render_home(&self, cx: &mut Context<Self>) -> AnyElement {
        match &self.home {
            Load::Ready(shelves) if shelves.is_empty() => empty(i18n::t("Hier ist noch nichts. Hör ein paar Songs, dann füllt sich die Startseite.")),
            Load::Ready(shelves) => div()
                .flex()
                .flex_col()
                .gap_10()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(heading(if self.signed_in { i18n::t("Für dich") } else { i18n::t("Entdecken") }))
                        .child(
                            Button::new("refresh-home")
                                .ghost()
                                .small()
                                .icon(Icon::new(Lucide::RefreshCw))
                                .label(i18n::t("Aktualisieren"))
                                .tooltip(i18n::t("Neue Vorschläge laden"))
                                .on_click(cx.listener(|this, _, _, cx| this.load_home(cx))),
                        ),
                )
                .children(shelves.iter().enumerate().map(|(ix, shelf)| self.render_shelf(ix, shelf, cx)))
                .into_any_element(),
            Load::Failed(err) => error_view(err),
            _ => loading(),
        }
    }

    /// Settings shows its sections as icons only when the content is narrow.
    fn settings_compact(&self) -> bool {
        self.content_width.get() - 64. < 720.
    }

    /// The width the settings cards get: the content minus the section list, gaps and padding.
    fn settings_room(&self) -> f32 {
        let nav = if self.settings_compact() { 36. + 16. } else { 200. + 40. };
        self.content_width.get() - 64. - nav - 32.
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let account = if self.signed_in {
            settings_row(
                i18n::t("Google-Konto"),
                i18n::t("Angemeldet. „Gefällt mir“, Playlists und Verlauf gehören zu diesem Konto."),
                Button::new("sign-out")
                    .small()
                    .ghost()
                    .icon(Icon::new(Lucide::LogOut))
                    .label(i18n::t("Abmelden"))
                    .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx)))
                    .into_any_element(),
            )
        } else {
            settings_row(
                i18n::t("Google-Konto"),
                i18n::t("Nicht angemeldet. Ohne Konto gibt es Werbung und keine Bibliothek."),
                Button::new("settings-sign-in")
                    .small()
                    .primary()
                    .icon(Icon::new(Lucide::LogIn))
                    .label(i18n::t("Anmelden"))
                    .disabled(!self.page_ready)
                    .on_click(cx.listener(|this, _, _, cx| this.sign_in(cx)))
                    .into_any_element(),
            )
        };

        let playback = settings_card(
            i18n::t("Wiedergabe"),
            vec![settings_row(
                i18n::t("Letzte Sitzung fortsetzen"),
                i18n::t("Beim Start mit derselben Warteschlange an derselben Stelle weitermachen."),
                AppSwitch::new("resume-switch")
                    .checked(self.settings.resume_session)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_resume_session(*checked, cx)))
                    .into_any_element(),
            )],
        );

        let integrations = settings_card(
            i18n::t("Anzeige außerhalb der App"),
            vec![
                settings_row(
                    i18n::t("Discord-Status"),
                    i18n::t("Zeigt in deinem Discord-Profil, welcher Song gerade läuft. Pausiert ist er weg."),
                    AppSwitch::new("discord-switch")
                        .checked(self.settings.discord)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_discord(*checked, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    i18n::t("Windows-Mediensteuerung"),
                    i18n::t("Song und Cover im Medien-Overlay von Windows, Medientasten der Tastatur."),
                    AppSwitch::new("media-switch")
                        .checked(self.settings.system_media)
                        .on_click(cx.listener(|this, checked: &bool, window, cx| this.set_system_media(*checked, window, cx)))
                        .into_any_element(),
                ),
            ],
        );

        let section = self.settings_section;
        let cards: Vec<AnyElement> = match section {
            SettingsSection::General => vec![settings_card(i18n::t("Konto"), vec![account]), playback],
            SettingsSection::Look => vec![self.render_theme_card(cx), self.render_look_card(cx)],
            SettingsSection::Integrations => vec![integrations],
            SettingsSection::Mods => vec![
                self.render_mods_card(cx),
                self.render_system_card(self.settings.always_on_top, cx),
                self.render_downloads_card(cx),
            ],
            SettingsSection::Version => vec![self.render_update_card(cx)],
        };
        let compact = self.settings_compact();
        let nav = div().flex().flex_col().gap_0p5().w(px(if compact { 36. } else { 200. })).flex_none().children(SettingsSection::ALL.into_iter().map(|s| {
            let active = s == section;
            div()
                .id(SharedString::from(format!("settings-section-{}", s.title())))
                .flex()
                .items_center()
                .gap_2p5()
                .h(px(36.))
                .map(|d| if compact { d.justify_center().tooltip(move |window, cx| Tooltip::new(s.title()).build(window, cx)) } else { d.px_3() })
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .text_color(if active { p::text() } else { p::muted() })
                .when(active, |d| d.bg(p::active()))
                .hover(|d| d.bg(p::hover()).text_color(p::text()))
                .child(Icon::new(s.icon()).size_4().when(active, |i| i.text_color(p::accent())))
                .when(!compact, |d| d.child(s.title()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings_section = s;
                    cx.notify();
                }))
        }));
        div()
            .flex()
            .map(|d| if compact { d.gap_4() } else { d.gap_10() })
            .w_full()
            .max_w(px(980.))
            .mx_auto()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .flex_none()
                    // Narrow, the heading moves over the cards; the icons start where the cards do.
                    .when(!compact, |d| d.child(heading(i18n::t("Einstellungen"))))
                    .when(compact, |d| d.pt(px(52.)))
                    .child(nav),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_4()
                    // Lines the first card up with the section list.
                    .when(!compact, |d| d.pt(px(52.)))
                    .when(compact, |d| d.child(div().h(px(36.)).flex().items_center().child(heading(i18n::t("Einstellungen")))))
                    .children(cards),
            )
            .into_any_element()
    }

    /// The color themes as small pictures of the app, as T3 Code shows its themes. The
    /// pictures are laid out in fractions of their size, so they shrink without spilling.
    fn render_theme_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let room = self.settings_room();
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
                // the sidebar card with its entries, the first one active
                .child(
                    at(0.03, 0.08, 0.19, 0.7)
                        .rounded(px(4.))
                        .bg(rgb(theme.panel))
                        .border_1()
                        .border_color(line)
                        .children((0..4).map(|row| {
                            at(0.16, 0.1 + row as f32 * 0.2, if row == 0 { 0.66 } else { 0.5 }, 0.11)
                                .rounded(px(2.))
                                .bg(if row == 0 { accent } else { line })
                                .when(row == 0, |d| d.opacity(0.8))
                        })),
                )
                // the content card with a heading and three covers
                .child(
                    at(0.25, 0.08, 0.72, 0.7)
                        .rounded(px(4.))
                        .bg(rgb(theme.bg))
                        .border_1()
                        .border_color(line)
                        .child(at(0.06, 0.13, 0.32, 0.1).rounded(px(2.)).bg(rgb(theme.text)).opacity(0.85))
                        .children((0..3).map(|tile| at(0.06 + tile as f32 * 0.31, 0.36, 0.26, 0.48).rounded(px(3.)).bg(rgb(theme.raised)).border_1().border_color(line))),
                )
                // the player on the frame, with the play button
                .child(
                    at(0.25, 0.8, 0.72, 0.16)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().size(px(7.)).rounded_full().bg(rgb(theme.text))),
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
                                .child(if theme.light { i18n::t("Hell") } else { i18n::t("Dunkel") })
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
            .child(div().px_5().pt_4().pb_1().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p::text()).child(i18n::t("Theme")))
            .child(div().px_5().pb_3().text_xs().text_color(p::muted()).child(i18n::t("Farben und Akzent der App, hell oder dunkel.")))
            .child(div().grid().grid_cols(columns).gap_3().px_4().pb_4().children(cards))
            .into_any_element()
    }

    fn set_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        self.settings.theme = index;
        self.settings.save();
        p::set_theme(index);
        apply_accent(cx);
        self.ensure_backdrop(cx);
        // The window's own surfaces follow too.
        cx.refresh_windows();
        cx.notify();
    }

    fn render_mods_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let switch = |id: &'static str, on: bool, set: fn(&mut Settings, bool)| {
            AppSwitch::new(id)
                .checked(on)
                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                    set(&mut this.settings, *checked);
                    this.mods_changed(cx);
                }))
                .into_any_element()
        };
        settings_card(
            i18n::t("Mods"),
            vec![
                settings_row(
                    i18n::t("Werbeblocker"),
                    i18n::t("Entfernt Werbung aus dem Player, was durchkommt wird übersprungen. Wirkt nach einem Neustart."),
                    switch("mod-adblock", self.settings.adblock, |s, on| s.adblock = on),
                ),
                settings_row(
                    i18n::t("Autoplay"),
                    i18n::t("Spielt nach dem Ende der Warteschlange ähnliche Songs weiter."),
                    switch("mod-autoplay", self.settings.autoplay, |s, on| s.autoplay = on),
                ),
                settings_row(
                    i18n::t("Synchronisierte Songtexte"),
                    i18n::t("Zeilen mit Zeitstempeln von LRCLIB, die beim Hören mitlaufen."),
                    switch("mod-synced", self.settings.synced_lyrics, |s, on| s.synced_lyrics = on),
                ),
                settings_row(
                    i18n::t("Taskleisten-Steuerung"),
                    i18n::t("Zurück, Play/Pause und Weiter in der Vorschau der Taskleiste."),
                    switch("mod-taskbar", self.settings.taskbar_buttons, |s, on| s.taskbar_buttons = on),
                ),
            ],
        )
    }

    fn render_downloads_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let has_ytdlp = download::find_ytdlp().is_some();
        let mut rows = vec![settings_row(
            i18n::t("Speicherort"),
            if has_ytdlp {
                i18n::t("MP3 mit Titel, Künstler, Album und Cover, über yt-dlp.")
            } else {
                i18n::t("yt-dlp fehlt. Installieren mit: winget install yt-dlp")
            },
            Button::new("open-downloads")
                .small()
                .ghost()
                .icon(IconName::FolderOpen)
                .label(i18n::t("Ordner öffnen"))
                .on_click(cx.listener(|this, _, _, cx| this.open_download_dir(cx)))
                .into_any_element(),
        )];
        for (ix, job) in self.downloads.jobs.iter().enumerate().rev().take(8) {
            let status = match job.status() {
                download::Status::Waiting => "wartet".to_string(),
                download::Status::Running(fraction) => format!("{:.0} %", fraction * 100.),
                download::Status::Done(_) => "fertig".to_string(),
                download::Status::Failed(err) => tr!("fehlgeschlagen: {err}", "failed: {err}"),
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
        settings_card(i18n::t("Downloads"), rows)
    }

    /// Sidebar size and the glass backdrop.
    /// Switches the app's language. Fields keep their text, so their hints are set anew;
    /// YouTube Music's own texts (shelf titles) follow after a restart.
    fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.language = language;
        self.settings.save();
        i18n::set_language(language);
        for (input, hint) in [
            (&self.search_input, "Songs, Alben, Künstler suchen"),
            (&self.new_playlist_input, "Name der Playlist"),
            (&self.folder_input, "Name des Ordners"),
            (&self.picker_input, "Playlist suchen oder neu benennen"),
        ] {
            input.update(cx, |state, cx| state.set_placeholder(i18n::t(hint), window, cx));
        }
        cx.refresh_windows();
        cx.notify();
    }

    fn render_look_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let languages = segmented(Language::ALL.into_iter().map(|language| {
            let selected = self.settings.language == language;
            segment(SharedString::from(format!("language-{}", language.code())), language.name(), selected)
                .on_click(cx.listener(move |this, _, window, cx| this.set_language(language, window, cx)))
                .into_any_element()
        }));
        let sizes = segmented(SidebarSize::ALL.into_iter().map(|size| {
            let selected = self.settings.sidebar_size == size;
            segment(SharedString::from(format!("sidebar-size-{}", size.name())), size.name(), selected)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.sidebar_size = size;
                    this.settings.save();
                    cx.notify();
                }))
                .into_any_element()
        }));
        settings_card(
            i18n::t("Ansicht"),
            vec![
                settings_row(
                    i18n::t("Sprache"),
                    i18n::t("Sprache der App. Die Texte von YouTube Music folgen nach einem Neustart."),
                    languages.into_any_element(),
                ),
                settings_row(i18n::t("Seitenleiste"), i18n::t("Größe der Einträge, Cover und Schrift links."), sizes.into_any_element()),
                settings_row(
                    i18n::t("Cover-Schimmer"),
                    i18n::t("Das Cover des laufenden Songs färbt den oberen Rand der Seite leicht ein."),
                    AppSwitch::new("ambient-switch")
                        .checked(self.ambient_on())
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            if p::is_light() {
                                this.settings.ambient_light = *checked;
                            } else {
                                this.settings.ambient = *checked;
                            }
                            this.settings.save();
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
            (p::faint(), i18n::t("Suche nach neuen Versionen …").to_string())
        } else if let Some(release) = &found {
            (p::accent(), tr!("Version {} ist verfügbar", "Version {} is available", release.version))
        } else if let UpdateState::Failed(_) = &self.update {
            (p::accent(), i18n::t("Die Installation hat nicht geklappt").to_string())
        } else if let Some(at) = self.update_checked_at {
            (p::good(), tr!("Aktuell · geprüft {}", "Up to date · checked {}", since(at)))
        } else {
            (p::faint(), i18n::t("Noch nicht geprüft").to_string())
        };
        let busy = self.update_checking || matches!(self.update, UpdateState::Installing(_));

        // Narrow, the button moves under the status instead of squeezing it letter by letter.
        let status = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_3()
            .gap_y_2()
            .px_5()
            .py_3p5()
            .border_t_1()
            .border_color(p::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_1()
                    .min_w(px(180.))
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
                    ),
            )
            .child(
                Button::new("check-updates")
                    .small()
                    .ghost()
                    .map(|b| if self.update_checking { b.loading(true) } else { b.icon(Icon::new(Lucide::RefreshCw)) })
                    .label(i18n::t("Nach Updates suchen"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.watch_for_updates(true, cx))),
            );

        // Two columns of changes where they have room, one where the content is narrow
        // (the room beside Settings' section list, as for the theme cards).
        let room = self.settings_room();
        let change_columns = if room < 560. { 1 } else { 2 };
        let release_box = found.map(|release| {
            let points = updater::changes(release.notes.as_deref());
            let shown = points.len().min(6);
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
                                .child(i18n::t("Wird heruntergeladen …"))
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
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1p5()
                    .child(
                        Button::new("restart-update")
                            .small()
                            .primary()
                            .icon(Icon::new(Lucide::RefreshCw))
                            .label(i18n::t("Jetzt neu starten"))
                            .on_click(cx.listener(|this, _, _, cx| this.restart_after_update(cx))),
                    )
                    .child(div().text_xs().text_color(p::muted()).child(i18n::t("Installiert, wirkt nach dem Neustart.")))
                    .into_any_element(),
                _ => div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("install-update")
                            .small()
                            .primary()
                            .icon(Icon::new(Lucide::Download))
                            .label(i18n::t("Herunterladen und installieren"))
                            .on_click(cx.listener(|this, _, _, cx| this.install_update(cx))),
                    )
                    .child(
                        Button::new("release-page")
                            .small()
                            .ghost()
                            .icon(Icon::new(Lucide::ExternalLink))
                            .label(i18n::t("Auf GitHub"))
                            .on_click(move |_, _, cx| cx.open_url(&page_url)),
                    )
                    .into_any_element(),
            };
            div()
                .mx_5()
                .mb_4()
                .px_4()
                .py_3()
                .rounded_lg()
                .bg(p::accent_soft())
                .flex()
                .flex_col()
                .gap_2p5()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(tr!("Version {}", "Version {}", release.version)))
                        .children(release.date.as_deref().map(|d| div().text_xs().text_color(p::muted()).child(tr!("vom {}", "from {}", german_date(d))))),
                )
                .when(!points.is_empty(), |d| {
                    d.child(
                        // One line per change, two columns: the list stays short however long the notes are.
                        div()
                            .grid()
                            .grid_cols(change_columns)
                            .gap_x_4()
                            .gap_y_1()
                            .children(points.into_iter().take(shown).map(|point| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(p::text())
                                    .child(div().flex_none().size(px(4.)).rounded_full().bg(p::accent()))
                                    .child(div().flex_1().min_w_0().truncate().child(point))
                            }))
                            .when(more > 0, |d| d.child(div().pl_4().text_xs().text_color(p::muted()).child(tr!("und {more} weitere", "and {more} more"))))
                    )
                })
                .child(action)
        });

        let failed = match &self.update {
            UpdateState::Failed(err) => Some(err.clone()),
            _ => self.update_error.clone(),
        };

        settings_card(
            i18n::t("Version"),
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
                    i18n::t("Automatisch nach Updates suchen"),
                    i18n::t("Beim Start und dann alle sechs Stunden."),
                    AppSwitch::new("update-switch")
                        .checked(self.settings.auto_update)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| this.set_auto_update(*checked, cx)))
                        .into_any_element(),
                ),
                settings_row(
                    i18n::t("Alle Versionen"),
                    i18n::t("Frühere Versionen und ihre Änderungen auf GitHub."),
                    Button::new("all-releases")
                        .small()
                        .ghost()
                        .icon(Icon::new(Lucide::Github))
                        .label(i18n::t("Releases"))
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
                .child(heading(i18n::t("Entdecken")))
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
                    let state = self.tile_state(&track.video_id);
                    let artists = div()
                        .flex()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(p::muted())
                        .child(div().flex_none().child(format!("{} ·\u{a0}", TileKind::Song.label())))
                        .child(div().flex_1().min_w_0().child(self.render_artist_links(&format!("tile-{key}-{ix}"), track, cx)));
                    tile_with(
                        ElementId::NamedInteger(format!("shelf-{key}").into(), ix as u64),
                        track.thumbnail.clone(),
                        track.title.clone(),
                        artists.into_any_element(),
                        TileKind::Song,
                        state,
                        cover_size,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let track = tracks[index].clone();
                        // The song in the player pauses and resumes here instead of starting over.
                        if this.tile_state(&track.video_id) != TileState::Idle {
                            this.toggle(cx);
                        } else if tracks.len() > 1 {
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
                        TileState::Idle,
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

        // The width the tiles are sized for, measured with the layout it was measured in.
        let sizing = self.shelf_widths.borrow().get(&shelf_ix).copied().unwrap_or(0.);
        let song_grid = only == Some(TileKind::Song) && tracks.len() >= 6;
        let step = if song_grid { song_column_width(sizing) } else { fitted_cover(sizing) + TILE_PADDING } + SHELF_GAP;
        self.keep_shelf_aligned(shelf_ix, step);
        let body = if song_grid {
            self.render_song_grid(shelf_ix, tracks, sizing, cx)
        } else {
            div()
                .id(ElementId::NamedInteger("shelf-scroll".into(), shelf_ix as u64))
                .track_scroll(&handle)
                .flex()
                .gap(px(SHELF_GAP))
                .overflow_x_scroll()
                // The wheel's vertical turn scrolls the page, not the carousel under the mouse.
                .restrict_scroll_to_axis()
                .pb_2()
                .children(self.shelf_tiles(shelf_ix, &shelf.items, fitted_cover(sizing), cx))
                // Scrolled by hand, the arrows follow.
                .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                .into_any_element()
        };
        // Measures the carousel and stores the width its tiles are sized for: its own width
        // plus what an open panel or a collapsed sidebar adds or takes away, both of this
        // frame's layout. Opening a panel changes both alike, so nothing has to be fitted
        // again and no frame shows the tiles at a passing size.
        let widths = self.shelf_widths.clone();
        let slack = self.width_slack();
        let measure = canvas(
            move |bounds, window, _| {
                let measured = bounds.size.width.as_f32() + slack;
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
                            .child(i18n::t("Alle anzeigen"))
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
                                    .tooltip(i18n::t("Zurückblättern"))
                                    .disabled(!can_back)
                                    .on_click(cx.listener(move |this, _, _, cx| this.page_shelf(shelf_ix, false, cx))),
                            )
                            .child(
                                Button::new(("shelf-forward", shelf_ix))
                                    .ghost()
                                    .small()
                                    .icon(IconName::ChevronRight)
                                    .tooltip(i18n::t("Weiterblättern"))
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
            .restrict_scroll_to_axis()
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
                .children((0..tracks.len()).map(|ix| div().w(px(320.)).max_w_full().child(self.render_song_cell(KEY, &tracks, ix, cx))))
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
                        .child(div().text_sm().text_color(p::muted()).child(tr!("{} Einträge", "{} items", items.len()))),
                ),
            )
            .child(grid)
            .into_any_element()
    }

    fn render_song_cell(&self, shelf_ix: usize, tracks: &Rc<Vec<Track>>, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let track = &tracks[ix];
        let state = self.tile_state(&track.video_id);
        let is_current = state != TileState::Idle;
        let menu = self.track_menu(track, None, cx);
        let list = tracks.clone();
        let video_id = track.video_id.clone();
        div()
            .id(ElementId::NamedInteger(format!("song-cell-{shelf_ix}").into(), ix as u64))
            .group("song-cell")
            .flex()
            .items_center()
            .gap_3()
            // The same inset as the shelf's title, so the covers line up under it.
            .px_2()
            .py_1p5()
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
                            // On hover: pause on the playing song, play on the others. The playing
                            // song's bars sit at the end of the row, where the others show their length.
                            .invisible()
                            .group_hover("song-cell", |d| d.visible())
                            .child(
                                Icon::empty()
                                    .path(if state == TileState::Playing { "app/pause.svg" } else { "app/play.svg" })
                                    .size_4()
                                    .text_color(rgb(0xffffff)),
                            ),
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
                    .child(self.render_artist_links(&format!("cell-{shelf_ix}-{ix}"), track, cx)),
            )
            // The song's length, or the playing bars in its place on the current song.
            .map(|d| {
                if is_current {
                    d.child(div().flex_none().child(playing_bars(state == TileState::Playing, 16.)))
                } else {
                    d.children(self.duration_of(track).map(song_length))
                }
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.tile_state(&video_id) != TileState::Idle {
                    this.toggle(cx);
                } else {
                    this.play_list(list.clone(), ix, None, cx);
                }
            }))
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
                    .child(heading(tr!("„{query}“", "“{query}”")))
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
                                        TileState::Idle,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
                                })),
                        )
                    })
                    .child(section_label(i18n::t("Songs")))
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
            return empty(i18n::t("Melde dich an, um deine Bibliothek zu sehen."));
        }
        match &self.library {
            Load::Ready(list) => {
                // Tiles are sized to fill the content's full width exactly; with a panel open or
                // the sidebar collapsed they keep that size and fewer or more fit in a row.
                let width = self.content_width.get() - 64.;
                let reference = self.content_reference.get() - 64.;
                let tile_width = fit_whole(if reference > 0. { reference } else { width }, TILE_COVER + TILE_PADDING)
                    .unwrap_or(TILE_COVER + TILE_PADDING);
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .child(heading(i18n::t("Bibliothek")))
                    .child(div().flex().flex_wrap().gap(px(SHELF_GAP)).children(list.iter().enumerate().map(|(ix, c)| {
                        let target = c.clone();
                        sized_tile(
                            ElementId::NamedInteger("library-tile".into(), ix as u64),
                            c.thumbnail.clone(),
                            c.title.clone(),
                            c.subtitle.clone(),
                            TileKind::Playlist,
                            TileState::Idle,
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
            .children({
                let top = self.collection_list.logical_scroll_top();
                let scrolled = top.item_ix > 0 || top.offset_in_item > px(0.);
                let more = self.collection_list.is_scrolled_to_end() == Some(false);
                self.scroll_fades("collection", p::bg(), (scrolled, more))
            })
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
        let count = if page.tracks.is_empty() { String::new() } else { tr!("{} Songs", "{} songs", page.tracks.len()) };
        let narrow = self.content_width.get() < 640.;
        let header_cover = cover(page.thumbnail.clone(), if narrow { 112. } else { 168. }, collection.kind == CollectionKind::Artist);
        let header_cover = if page.owned && self.signed_in && collection.playlist_id().is_some() {
            self.render_editable_cover(collection, header_cover, cx)
        } else {
            header_cover
        };
        div()
            .flex()
            .items_end()
            .gap_6()
            .pb_6()
            .child(header_cover)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .child(section_label(match collection.kind {
                        CollectionKind::Album => i18n::t("Album"),
                        CollectionKind::Artist => i18n::t("Künstler"),
                        CollectionKind::Playlist => i18n::t("Playlist"),
                        CollectionKind::Other => i18n::t("Liste"),
                    }))
                    .child(
                        div()
                            .map(|d| if narrow { d.text_2xl() } else { d.text_3xl() })
                            .font_weight(FontWeight::BOLD)
                            .text_color(p::text())
                            .child(page.title.clone()),
                    )
                    .child(div().text_sm().text_color(p::muted()).child(page.subtitle.clone()))
                    .child(
                        // The buttons wrap onto a second line rather than run out of the page.
                        div()
                            .mt_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("play-all")
                                    .primary()
                                    .small()
                                    .icon(IconName::Play)
                                    .label(i18n::t("Abspielen"))
                                    .disabled(page.tracks.is_empty())
                                    .on_click(play_all),
                            )
                            .child(
                                Button::new("shuffle-all")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Shuffle))
                                    .label(i18n::t("Zufall"))
                                    .disabled(page.tracks.is_empty())
                                    .on_click(shuffle_all),
                            )
                            .child({
                                let tracks = list.tracks.clone();
                                Button::new("download-all")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Download))
                                    .label(i18n::t("Herunterladen"))
                                    .disabled(page.tracks.is_empty())
                                    .on_click(cx.listener(move |this, _, _, cx| this.download((*tracks).clone(), cx)))
                            })
                            .when(page.owned && self.signed_in && collection.playlist_id().is_some(), |d| {
                                let (edit, delete) = (collection.clone(), collection.clone());
                                d.child(
                                    Button::new("edit-playlist")
                                        .ghost()
                                        .small()
                                        .icon(Icon::new(Lucide::Pencil))
                                        .label(i18n::t("Bearbeiten"))
                                        .on_click(cx.listener(move |this, _, window, cx| this.open_playlist_editor(edit.clone(), false, window, cx))),
                                )
                                .child(
                                    Button::new("delete-playlist")
                                        .ghost()
                                        .small()
                                        .icon(Icon::new(Lucide::Trash))
                                        .tooltip(i18n::t("Playlist löschen"))
                                        .on_click(cx.listener(move |this, _, window, cx| this.open_playlist_editor(delete.clone(), true, window, cx))),
                                )
                            })
                            .child({
                                let url = collection.share_url();
                                Button::new("share-collection")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(Lucide::Link))
                                    .tooltip(i18n::t("Link kopieren"))
                                    .on_click(cx.listener(move |this, _, _, cx| this.copy_link(url.clone(), cx)))
                            })
                            .child(div().ml_2().font_family(p::MONO).text_xs().text_color(p::faint()).child(count)),
                    ),
            )
            .into_any_element()
    }

    /// The cover of one of the account's playlists: a click picks a new picture, the
    /// right-click menu can also go back to the one made from the songs.
    fn render_editable_cover(&self, collection: &Collection, cover: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let menu_target = collection.clone();
        let target = collection.clone();
        div()
            .id("edit-cover")
            .group("edit-cover")
            .relative()
            .flex_none()
            .cursor_pointer()
            .child(cover)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(6.))
                    .bg(rgba(0x000000a0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgb(0xffffff))
                    .invisible()
                    .group_hover("edit-cover", |d| d.visible())
                    .child(Icon::new(Lucide::ImagePlus).size_6())
                    .child(i18n::t("Bild ändern")),
            )
            .tooltip(|window, cx| Tooltip::new(i18n::t("Eigenes Bild für die Playlist wählen")).build(window, cx))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_playlist_cover(target.clone(), cx)))
            .context_menu(move |menu, _, _| {
                let (pick, remove) = (this.clone(), this.clone());
                let (pick_target, remove_target) = (menu_target.clone(), menu_target.clone());
                menu.item(PopupMenuItem::new(i18n::t("Bild ändern …")).icon(Icon::new(Lucide::ImagePlus)).on_click(move |_, _, cx| {
                    pick.update(cx, |this, cx| this.pick_playlist_cover(pick_target.clone(), cx)).ok();
                }))
                .item(PopupMenuItem::new(i18n::t("Eigenes Bild entfernen")).icon(Icon::new(Lucide::ImageMinus)).on_click(move |_, _, cx| {
                    remove.update(cx, |this, cx| this.remove_playlist_cover(remove_target.clone(), cx)).ok();
                }))
            })
            .into_any_element()
    }

    fn render_track_list(&self, list: &TrackList, cx: &mut Context<Self>) -> AnyElement {
        if list.tracks.is_empty() {
            return empty(i18n::t("Keine Songs gefunden."));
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
        let signed_in = self.signed_in;
        // The rating is only known for the song that plays.
        let rating = self.like.filter(|_| self.current().is_some_and(|t| t.video_id == track.video_id));
        let track = track.clone();
        Rc::new(move |menu, _, _| {
            let item = |label: &'static str, icon: Lucide, action: Rc<dyn Fn(&mut YtmApp, &mut Window, &mut Context<YtmApp>)>| {
                let this = this.clone();
                PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| {
                    let action = action.clone();
                    this.update(cx, |this, cx| action(this, window, cx)).ok();
                })
            };
            let t = track.clone();
            let mut menu = menu.item(item(i18n::t("Als Nächstes spielen"), Lucide::ListStart, Rc::new(move |this, _, cx| this.add_to_queue(t.clone(), true, cx))));
            let t = track.clone();
            menu = menu.item(item(i18n::t("Zur Warteschlange hinzufügen"), Lucide::ListEnd, Rc::new(move |this, _, cx| this.add_to_queue(t.clone(), false, cx))));
            let t = track.clone();
            menu = menu.item(item(i18n::t("Song-Radio starten"), Lucide::Radio, Rc::new(move |this, _, cx| this.play_radio(t.clone(), cx))));
            let t = track.clone();
            menu = menu.item(item(i18n::t("Herunterladen"), Lucide::Download, Rc::new(move |this, _, cx| this.download(vec![t.clone()], cx))));
            if signed_in {
                let (t, status) = (track.clone(), rating);
                menu = menu.separator().item(item(
                    if status == Some(LikeStatus::Like) { i18n::t("Gefällt mir entfernen") } else { i18n::t("Gefällt mir") },
                    Lucide::ThumbsUp,
                    Rc::new(move |this, _, cx| {
                        let next = if status == Some(LikeStatus::Like) { LikeStatus::Indifferent } else { LikeStatus::Like };
                        this.rate(t.clone(), next, cx)
                    }),
                ));
                let t = track.clone();
                menu = menu.item(item(
                    if status == Some(LikeStatus::Dislike) { i18n::t("Gefällt mir nicht entfernen") } else { i18n::t("Gefällt mir nicht") },
                    Lucide::ThumbsDown,
                    Rc::new(move |this, _, cx| {
                        let next = if status == Some(LikeStatus::Dislike) { LikeStatus::Indifferent } else { LikeStatus::Dislike };
                        this.rate(t.clone(), next, cx)
                    }),
                ));
            }
            let url = track.share_url();
            menu = menu.item(item(i18n::t("Link kopieren"), Lucide::Link, Rc::new(move |this, _, cx| this.copy_link(url.clone(), cx))));
            if let Some(artist) = track.artist_page() {
                menu = menu.separator().item(item(
                    i18n::t("Zum Künstler"),
                    Lucide::CircleUserRound,
                    Rc::new(move |this, _, cx| this.navigate(Route::Collection(artist.clone()), cx)),
                ));
            }
            if let Some(album) = track.album_page() {
                menu = menu.item(item(i18n::t("Zum Album"), Lucide::Disc3, Rc::new(move |this, _, cx| this.navigate(Route::Collection(album.clone()), cx))));
            }
            if signed_in {
                let t = track.clone();
                menu = menu.separator().item(item(
                    i18n::t("Zu Playlist hinzufügen …"),
                    Lucide::ListPlus,
                    Rc::new(move |this, window, cx| this.open_playlist_picker(t.clone(), window, cx)),
                ));
            }
            if let Some(playlist_id) = remove_from.clone().filter(|_| track.set_video_id.is_some()) {
                let t = track.clone();
                menu = menu.item(item(
                    i18n::t("Aus dieser Playlist entfernen"),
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
            // The album column narrows first when the content gets narrow, then goes.
            .map(|d| match self.content_width.get() {
                w if w < 720. => d,
                w if w < 960. => d.child(div().w(px(150.)).flex_none().text_xs().text_color(p::faint()).child(album_link)),
                _ => d.child(div().w(px(220.)).flex_none().text_xs().text_color(p::faint()).child(album_link)),
            })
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
                    // Below the button and right-aligned to it; gpui flips it upward near
                    // the bottom of the window, so it always hangs off a corner.
                    .dropdown_menu_with_anchor(Anchor::TopRight, {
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
    /// A song's length: from its list, or looked up (see `ask_durations`).
    fn duration_of(&self, track: &Track) -> Option<String> {
        track.duration.clone().or_else(|| self.durations.borrow().get(&track.video_id).cloned())
    }

    /// Looks up the lengths of songs that came without one, fifty to a request, through the
    /// endpoint YouTube Music fills its own queue from. Each song is asked for once.
    fn ask_durations<'a>(&self, tracks: impl Iterator<Item = &'a Track>, cx: &mut Context<Self>) {
        let missing: Vec<String> = {
            let known = self.durations.borrow();
            let mut asked = self.durations_asked.borrow_mut();
            tracks
                .filter(|t| t.duration.is_none() && !known.contains_key(&t.video_id))
                .filter(|t| asked.insert(t.video_id.clone()))
                .map(|t| t.video_id.clone())
                .collect()
        };
        for ids in missing.chunks(50) {
            let request = self.bridge.update(cx, |b, cx| b.call("music/get_queue", serde_json::json!({ "videoIds": ids }), cx));
            let durations = self.durations.clone();
            cx.spawn(async move |this, cx| {
                match request.await {
                    Ok(value) => {
                        let found = api::parse_next(&value).tracks;
                        let mut durations = durations.borrow_mut();
                        for track in found {
                            if let Some(length) = track.duration {
                                durations.insert(track.video_id, length);
                            }
                        }
                    }
                    Err(err) => log::warn!("song lengths: {err:#}"),
                }
                this.update(cx, |_, cx| cx.notify()).ok();
            })
            .detach();
        }
    }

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
            // One slot at the end: the song's length, the playing bars instead of it on the
            // current song, and the remove button over it on hover.
            .child(
                div()
                    .relative()
                    .flex_none()
                    .min_w(px(28.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .map(|d| {
                        if is_current {
                            d.child(playing_bars(!self.player.paused, 16.))
                        } else {
                            d.children(
                                self.duration_of(track).map(|t| div().group_hover("queue-row", |d| d.invisible()).child(song_length(t))),
                            )
                            .child(
                                div().absolute().right_0().invisible().group_hover("queue-row", |d| d.visible()).child(
                                    Button::new(("queue-remove", ix))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .tooltip(i18n::t("Aus der Warteschlange"))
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
        self.ask_durations(self.queue.iter(), cx);
        let upcoming = self.queue_index.map_or(self.queue.len(), |i| self.queue.len().saturating_sub(i + 1));
        div()
            .flex()
            .flex_col()
            .w(px(SIDE_PANEL_WIDTH))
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
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p::text()).child(i18n::t("Warteschlange")))
                            .child(div().text_xs().text_color(p::faint()).child(tr!("{upcoming} als Nächstes", "{upcoming} up next"))),
                    )
                    .child(
                        Button::new("clear-queue")
                            .ghost()
                            .xsmall()
                            .label(i18n::t("Leeren"))
                            .tooltip(i18n::t("Alles nach dem aktuellen Song entfernen"))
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
                )
                .children(self.scroll_fades("queue", p::bg(), scroll_edges(&self.queue_scroll.0.borrow().base_handle))),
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
                .w(px(SIDE_PANEL_WIDTH))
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
                        .child(i18n::t("Songtext")),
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
                        .child(div().pb_2().font_family(p::MONO).text_xs().text_color(p::faint()).child(i18n::t("Quelle: LRCLIB")))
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
                .child(i18n::t("Für diesen Song gibt es keinen Songtext."))
                .into_any_element(),
            Load::Failed(err) => div().text_xs().text_color(p::faint()).child(err.clone()).into_any_element(),
            _ => div().flex().justify_center().py_8().child(logo_loader("lyrics-loader", px(32.))).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .w(px(SIDE_PANEL_WIDTH))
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
                    .child(i18n::t("Songtext")),
            )
            .child(div().id("lyrics-scroll").flex_1().min_h_0().overflow_y_scrollbar().px_5().pb_6().child(body))
            .into_any_element()
    }

    fn render_related(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.related {
            Load::Ready(related) if related.shelves.is_empty() && related.about.is_none() => div()
                .text_sm()
                .text_color(p::muted())
                .child(i18n::t("YouTube Music kennt zu diesem Song nichts Ähnliches."))
                .into_any_element(),
            Load::Ready(related) => {
                let mut sections: Vec<AnyElement> = Vec::new();
                for (shelf_ix, shelf) in related.shelves.iter().enumerate() {
                    let key = 7000 + shelf_ix;
                    let tracks = shelf_tracks(&shelf.items);
                    self.ask_durations(tracks.iter(), cx);
                    let mut rows: Vec<AnyElement> = (0..tracks.len()).map(|ix| self.render_song_cell(key, &tracks, ix, cx)).collect();
                    for (ix, item) in shelf.items.iter().enumerate() {
                        let ShelfItem::Collection(collection) = item else { continue };
                        rows.push(self.render_related_collection(key, ix, collection, cx));
                    }
                    if rows.is_empty() {
                        continue;
                    }
                    // The first shelf ("You might also like") is what the panel's own title
                    // says already; only the shelves after it are named.
                    let first = sections.is_empty();
                    sections.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .when(!first, |d| {
                                d.child(div().px_1p5().pb_1().text_sm().font_weight(FontWeight::MEDIUM).text_color(p::text()).child(shelf.title.clone()))
                            })
                            .children(rows)
                            .into_any_element(),
                    );
                }
                if let Some((title, text)) = &related.about {
                    sections.push(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .px_1p5()
                            .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p::text()).child(if title.is_empty() {
                                i18n::t("Über den Künstler").to_string()
                            } else {
                                title.clone()
                            }))
                            .child(div().text_sm().line_height(rems(1.6)).text_color(p::muted()).child(text.clone()))
                            .into_any_element(),
                    );
                }
                div().flex().flex_col().gap_6().children(sections).into_any_element()
            }
            Load::Failed(err) => div().text_xs().text_color(p::faint()).child(err.clone()).into_any_element(),
            Load::Idle if self.related_browse_id.is_none() && self.current().is_some() => {
                div().flex().justify_center().py_8().child(logo_loader("related-wait", px(32.))).into_any_element()
            }
            Load::Idle => div().text_sm().text_color(p::muted()).child(i18n::t("Spiel einen Song, dann steht hier Ähnliches.")).into_any_element(),
            Load::Loading => div().flex().justify_center().py_8().child(logo_loader("related-loader", px(32.))).into_any_element(),
        };
        div()
            .flex()
            .flex_col()
            .w(px(SIDE_PANEL_WIDTH))
            .h_full()
            .flex_none()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(52.))
                    .px_4()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p::text())
                    .child(i18n::t("Ähnliches")),
            )
            .child(div().id("related-scroll").flex_1().min_h_0().overflow_y_scrollbar().px_2().pb_2().child(body))
    }

    /// A playlist, album or artist in the "Related" panel: a compact row that opens its page.
    fn render_related_collection(&self, key: usize, ix: usize, collection: &Collection, cx: &mut Context<Self>) -> AnyElement {
        let kind = TileKind::of(&collection.kind);
        let target = collection.clone();
        div()
            .id(ElementId::NamedInteger(format!("related-{key}").into(), ix as u64))
            .flex()
            .items_center()
            .gap_3()
            .p_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(p::hover()))
            .child(div().flex_none().child(cover(collection.thumbnail.clone(), 46., kind == TileKind::Artist)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().truncate().text_color(p::text()).child(collection.title.clone()))
                    .child(div().text_xs().truncate().text_color(p::muted()).child(kind_subtitle(kind, &collection.subtitle))),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.navigate(Route::Collection(target.clone()), cx)))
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
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(if big { 12. } else { 4. }))
            .child(
                transport_button("shuffle", "app/shuffle.svg", big)
                    .mode(self.settings.shuffle)
                    .tooltip(if self.settings.shuffle { i18n::t("Zufallswiedergabe: an") } else { i18n::t("Zufallswiedergabe: aus") })
                    .build()
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_shuffle(cx))),
            )
            .child(
                transport_button("prev", "app/skip-back.svg", big)
                    .enabled(has_track)
                    .build()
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
                    .when(has_track, |d| d.cursor_pointer().hover(|d| d.bg(p::accent()).text_color(p::on_accent())))
                    .child(if self.player.buffering && !self.player.paused {
                        logo_loader_in("buffering-loader", px(20.), p::frame())
                    } else {
                        Icon::empty()
                            .path(if self.player.paused || !has_track { "app/play.svg" } else { "app/pause.svg" })
                            .size(px(if big { 24. } else { 17. }))
                            .into_any_element()
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .child(
                transport_button("next", "app/skip-forward.svg", big)
                    .enabled(has_track)
                    .build()
                    .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
            )
            .child(
                transport_button(
                    "repeat",
                    if self.settings.repeat == Repeat::One { "app/repeat-once.svg" } else { "app/repeat.svg" },
                    big,
                )
                .mode(self.settings.repeat != Repeat::Off)
                .tooltip(match self.settings.repeat {
                    Repeat::Off => i18n::t("Wiederholen: aus"),
                    Repeat::All => i18n::t("Wiederholen: ganze Warteschlange"),
                    Repeat::One => i18n::t("Wiederholen: dieser Song"),
                })
                .build()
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
                .w(px(42.))
                .flex_none()
                .flex()
                .when(align_end, |d| d.justify_end())
                .font_family(p::MONO)
                .text_size(px(11.5))
                .text_color(p::muted())
                .child(text)
        };
        div()
            .flex()
            .items_center()
            .gap_3()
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
                    .tooltip(if self.player.volume == 0 { i18n::t("Ton an") } else { i18n::t("Stumm") })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_mute(cx))),
            )
            .when(with_bar, |d| {
                d.child(div().w(px(96.)).child(self.render_bar(
                    "volume-bar",
                    self.player.volume as f32 / 100.,
                    self.volume_bounds.clone(),
                    BarDrag::Volume,
                    true,
                    cx,
                )))
            })
    }

    /// Soft fades over the top and bottom of a scroll area, in the color under it, for the
    /// edges that have more content beyond them. Each fades in when it is needed and out
    /// again when it is not, instead of popping. `id` tells the scroll areas apart.
    fn scroll_fades(&self, id: &str, color: Rgba, (top, bottom): (bool, bool)) -> Vec<AnyElement> {
        const HEIGHT: f32 = 22.;
        let mut shown = self.fades_shown.borrow_mut();
        let mut fades = Vec::new();
        for (to_top, on) in [(true, top), (false, bottom)] {
            let key = format!("{id}-fade-{}", if to_top { "top" } else { "bottom" });
            if on {
                shown.insert(key.clone());
            } else if !shown.contains(&key) {
                continue;
            }
            fades.push(
                div()
                    .absolute()
                    .left_0()
                    .w_full()
                    .h(px(HEIGHT))
                    .map(|d| if to_top { d.top_0() } else { d.bottom_0() })
                    .bg(linear_gradient(
                        if to_top { 180. } else { 0. },
                        linear_color_stop(p::with_alpha(color, 0x8c), 0.),
                        linear_color_stop(p::with_alpha(color, 0), 1.),
                    ))
                    .with_animation(
                        ElementId::Name(format!("{key}-{on}").into()),
                        Animation::new(Duration::from_millis(220)).with_easing(ease_in_out),
                        move |d, t| d.opacity(if on { t } else { 1. - t }),
                    )
                    .into_any_element(),
            );
        }
        fades
    }

    /// Whether the cover shimmer is on for the current theme. It only flatters dark themes,
    /// so light ones have their own switch, off at first.
    fn ambient_on(&self) -> bool {
        if p::is_light() { self.settings.ambient_light } else { self.settings.ambient }
    }

    fn open_fullscreen(&mut self, open: bool, cx: &mut Context<Self>) {
        self.fullscreen = open && self.current().is_some();
        // The full-screen player's background is the blurred cover, glow setting or not.
        self.ensure_backdrop(cx);
        cx.notify();
    }

    /// Fetches and blurs the playing song's cover for the backdrop, once per song.
    fn ensure_backdrop(&mut self, cx: &mut Context<Self>) {
        if !self.ambient_on() && !self.fullscreen {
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

    /// A blurred copy of the playing song's cover that tints the top of the content and fades
    /// into the page further down. A tiny version of the cover, stretched, does the blur.
    /// `width` is the whole content row, side panel included: the image keeps that size
    /// when a panel opens and is only cut off, so nothing behind the glass moves.
    fn render_ambient(&self, width: f32) -> Option<AnyElement> {
        if !self.ambient_on() {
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
                    180.,
                    linear_color_stop(p::with_alpha(p::bg(), if p::is_light() { 0xd8 } else { 0xb4 }), 0.),
                    linear_color_stop(p::bg(), 0.55),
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
                    .tooltip(|window, cx| Tooltip::new(i18n::t("Vollbild-Player")).build(window, cx))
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
                            .child(track.as_ref().map(|t| t.title.clone()).unwrap_or_else(|| i18n::t("Nichts läuft").into()))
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
                            .child(i18n::t("Werbung · der Song startet gleich"))
                            .into_any_element()
                    } else {
                        match &track {
                            // Each artist links to their own page.
                            Some(t) => self.render_artist_links("dock", t, cx),
                            None => div()
                                .text_xs()
                                .text_color(p::muted())
                                .child(i18n::t("Such dir oben einen Song aus"))
                                .into_any_element(),
                        }
                    }),
            )
            // The thumb likes the song in one click; disliking and sharing are in the "…" menu.
            .when(has_track && self.signed_in && !self.player.ad, |d| {
                let liked = self.like == Some(LikeStatus::Like);
                d.child(
                    div()
                        .id("now-like")
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .text_color(if liked { p::accent() } else { p::muted() })
                        .hover(move |d| if liked { d.bg(p::hover()) } else { d.bg(p::hover()).text_color(p::text()) })
                        .child(Icon::new(Lucide::ThumbsUp).size(px(16.)))
                        .tooltip(move |window, cx| {
                            Tooltip::new(if liked { i18n::t("Gefällt mir entfernen") } else { i18n::t("Gefällt mir") }).build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_like(cx))),
                )
            })
            .children(menu.map(|menu| {
                Button::new("now-menu")
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .tooltip(i18n::t("Gefällt mir, Teilen und mehr"))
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
                    .tooltip(i18n::t("Songtext"))
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Lyrics, cx))),
            )
            .child(
                Button::new("related")
                    .ghost()
                    .small()
                    .icon(toggle_icon(Lucide::Blend, self.side_panel == Some(SidePanel::Related)))
                    .tooltip(i18n::t("Ähnliches"))
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Related, cx))),
            )
            .child(
                Button::new("queue")
                    .ghost()
                    .small()
                    .icon(toggle_icon(Lucide::ListMusic, self.side_panel == Some(SidePanel::Queue)))
                    .tooltip(i18n::t("Warteschlange"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Queue, cx))),
            )
            .child(self.render_volume(!compact, cx))
            .child(
                Button::new("fullscreen")
                    .ghost()
                    .small()
                    .icon(Icon::new(Lucide::Maximize2))
                    .tooltip(i18n::t("Vollbild-Player"))
                    .disabled(!has_track)
                    .on_click(cx.listener(|this, _, _, cx| this.open_fullscreen(true, cx))),
            );

        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(80.))
            .px_4()
            .gap_4()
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
                    // Each artist on its own, linked to their page, all on one line: names that
                    // do not fit shorten with an ellipsis instead of breaking onto a new line.
                    .child(
                        div()
                            .flex()
                            .justify_center()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_base()
                            .text_color(p::muted())
                            .children(track.artist_pages().into_iter().enumerate().map(|(ix, (name, page))| {
                                let comma = ix > 0;
                                div()
                                    .id(ElementId::NamedInteger("fs-artist".into(), ix as u64))
                                    .flex()
                                    .min_w_0()
                                    .when(comma, |d| d.child(div().flex_none().child(", ")))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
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
                            .tooltip(if liked { i18n::t("Gefällt mir entfernen") } else { i18n::t("Gefällt mir") })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_like(cx))),
                    )
                    .child(
                        Button::new("fs-dislike")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::ThumbsDown).when(disliked, |i| i.text_color(p::accent())))
                            .tooltip(if disliked { i18n::t("Gefällt mir nicht entfernen") } else { i18n::t("Gefällt mir nicht") })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_dislike(cx))),
                    )
                    .child(
                        Button::new("fs-share")
                            .ghost()
                            .small()
                            .icon(Icon::new(Lucide::Link))
                            .tooltip(i18n::t("Link kopieren"))
                            .on_click(cx.listener(move |this, _, _, cx| this.copy_link(share.clone(), cx))),
                    )
                    .child(
                        Button::new("fs-lyrics")
                            .ghost()
                            .small()
                            .icon(toggle_icon(Lucide::MicVocal, self.side_panel == Some(SidePanel::Lyrics)))
                            .tooltip(i18n::t("Songtext"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Lyrics, cx))),
                    )
                    .child(
                        Button::new("fs-related")
                            .ghost()
                            .small()
                            .icon(toggle_icon(Lucide::Blend, self.side_panel == Some(SidePanel::Related)))
                            .tooltip(i18n::t("Ähnliches"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Related, cx))),
                    )
                    .child(
                        Button::new("fs-queue")
                            .ghost()
                            .small()
                            .icon(toggle_icon(Lucide::ListMusic, self.side_panel == Some(SidePanel::Queue)))
                            .tooltip(i18n::t("Warteschlange"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel(SidePanel::Queue, cx))),
                    )
                    .child(self.render_volume(true, cx)),
            );

        // An open panel runs the full height on the right, as in the main window; the player
        // stays centered in the room left of it.
        // Its rows and scroll fades are square: they stop a corner's radius above the bottom,
        // so they cannot poke out past the rounded corners.
        let side = self.side_panel.map(|panel| {
            div()
                .flex_none()
                .h_full()
                .pb(px(CARD_RADIUS))
                .rounded(px(CARD_RADIUS))
                .overflow_hidden()
                .bg(p::bg())
                .border_1()
                .border_color(p::glass_border())
                .child(match panel {
                    SidePanel::Queue => self.render_queue(cx).into_any_element(),
                    SidePanel::Lyrics => self.render_lyrics(cx).into_any_element(),
                    SidePanel::Related => self.render_related(cx).into_any_element(),
                })
        });

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(p::frame())
            // The blurred cover fills the whole background evenly, behind one even veil: no
            // letterbox bars of a video thumbnail, no fade into black at the bottom.
            .children(self.backdrop.clone().filter(|(id, _)| *id == track.video_id).map(|(key, image)| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .child(img(image).size_full().object_fit(ObjectFit::Cover))
                    .with_animation(
                        ElementId::Name(format!("fs-backdrop-{key}").into()),
                        Animation::new(Duration::from_millis(600)),
                        |layer, t| layer.opacity(t),
                    )
            }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(p::with_alpha(p::frame(), if p::is_light() { 0xb0 } else { 0x9c })),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .gap_2()
                    // The same inset as the cards of the main window, on every side.
                    .p_2()
                    .child(div().flex().flex_1().min_w_0().items_center().justify_center().pt(px(48.)).pb_6().child(info))
                    .children(side),
            )
            .child(
                div().absolute().top(px(12.)).left(px(12.)).child(
                    Button::new("close-fullscreen")
                        .ghost()
                        .icon(Icon::new(IconName::ChevronDown))
                        .label(i18n::t("Verkleinern"))
                        .tooltip(i18n::t("Zurück zur App (Esc)"))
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
        let _ = SidePanel::Queue;
        let focus_handle = self.focus_handle.clone();
        // The border is drawn by `card_corners` on top, so pictures inside cannot cover it.
        let card = || div().rounded(px(CARD_RADIUS)).overflow_hidden().bg(p::bg());
        let fullscreen = self.fullscreen && self.overlay.is_none() && self.current().is_some();
        // The player spans the window; narrow, it drops the volume bar.
        let window_width = f32::from(window.viewport_size().width);
        let compact_dock = window_width < 980.;
        // The cover glow is as wide as the content and its side panel together.
        let ambient_width = window_width - self.sidebar_width() - 24.;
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
                    .px_2()
                    // A click gives the keyboard back to the player first; a text field that is
                    // clicked takes it again in the bubble phase.
                    .capture_any_mouse_down(move |_, window, cx| window.focus(&focus_handle, cx))
                    .child(self.render_sidebar(cx))
                    .child(
                        card()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .children(self.render_ambient(ambient_width))
                            .child(div().relative().flex().flex_col().size_full().child(self.render_content(cx)))
                            .child({
                                let width = self.content_width.clone();
                                let reference = self.content_reference.clone();
                                let slack = self.width_slack();
                                let entity = cx.entity().downgrade();
                                canvas(
                                    move |bounds, window, _| {
                                        let measured = f32::from(bounds.size.width);
                                        let wide = measured + slack;
                                        let reference_moved = (reference.get() - wide).abs() > 1.;
                                        reference.set(wide);
                                        if (width.get() - measured).abs() > 1. || reference_moved {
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
                        Some(SidePanel::Related) => {
                            d.child(card().relative().flex_none().child(self.render_related(cx)).children(card_corners()))
                        }
                        None => d,
                    }),
            ))
            // The player sits on the frame under everything, as wide as the window.
            .when(!fullscreen, |d| d.child(self.render_player_bar(compact_dock, cx)))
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
            .children(self.playlist_picker.clone().map(|track| self.render_playlist_picker(&track, cx)))
            .children(self.playlist_editor.as_ref().map(|editor| self.render_playlist_editor(editor, cx)))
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

/// A song's length at the end of a compact row (queue, related songs).
fn song_length(text: String) -> AnyElement {
    div().flex_none().text_xs().text_color(p::faint()).child(text).into_any_element()
}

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
                icon: 16.,
                row_height: 46.,
                cover: 34.,
                title_text: 13.5,
                sub_text: 12.,
            },
            SidebarSize::Normal => Self {
                width: 276.,
                icon: 18.,
                row_height: 56.,
                cover: 42.,
                title_text: 14.5,
                sub_text: 12.5,
            },
            SidebarSize::Gross => Self {
                width: 308.,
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
/// From the sidebar card's edge to a cover: the list's padding (8 px) and the row's (6 px).
const SIDEBAR_INSET: f32 = 14.;
/// The sidebar's collapse button.
const SIDEBAR_TOGGLE: f32 = 30.;
/// Corner radius of the content card and side panels.
const CARD_RADIUS: f32 = 12.;

/// The sign of the playing song: four bars in the accent that bounce while music plays,
/// each a little behind the one before. Paused, they lie flat as four short stubs, so the
/// sign never freezes in some random pose.
fn playing_bars(playing: bool, height: f32) -> AnyElement {
    playing_bars_in(playing, height, p::accent())
}

/// The playing sign in another color, for where it sits on the accent.
///
/// The bars move on the GPU: each is an SVG stretched up and down by a timed transformation,
/// which GPUI plays without rebuilding the app. An element animation would redraw the whole
/// app for every frame for as long as a song plays.
fn playing_bars_in(playing: bool, height: f32, color: Rgba) -> AnyElement {
    let bar_width = (height / 6.).max(2.);
    let row = div().flex().items_end().gap(px(bar_width * 0.6)).h(px(height));
    if !playing {
        let rest = |_| div().w(px(bar_width)).h(px(bar_width)).rounded(px(bar_width / 2.)).bg(color).opacity(0.7);
        return row.children((0..4).map(rest)).into_any_element();
    }
    // A bar spans the full height and is squeezed toward its foot: scaled about its middle,
    // then moved down by what the scaling took off below.
    const LOW: f32 = 0.25;
    let low = Transformation::default()
        .with_scaling(size(1., LOW))
        .with_translation(point(px(0.), px(height * (1. - LOW) / 2.)));
    row.children((0..4u64).map(|ix| {
        svg()
            .path("app/level-bar.svg")
            .w(px(bar_width))
            .h(px(height))
            .flex_none()
            .text_color(color)
            .with_timed_transformation(
                // Each bar at its own pace, so they never move in step.
                TimedTransformation::new(Duration::from_millis(450 + ix * 65))
                    .from(low)
                    .to(Transformation::default())
                    .with_easing(TransformEasing::EaseInOut)
                    .alternate(),
            )
    }))
    .into_any_element()
}

/// Whether a scroll area has content hidden above and below.
fn scroll_edges(handle: &ScrollHandle) -> (bool, bool) {
    let (offset, max) = (handle.offset().y, handle.max_offset().y);
    (offset < px(-0.5), max > px(0.5) && offset > -max + px(0.5))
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

/// One of the player's small buttons (shuffle, previous, next, repeat), all drawn alike:
/// just the icon, with the same hover wash as every ghost button. A mode that is on shows
/// in the accent with a dot under it, without a background of its own.
fn transport_button(id: &'static str, icon: &'static str, big: bool) -> TransportButton {
    TransportButton { id, icon, big, on: None, enabled: true, tooltip: None }
}

struct TransportButton {
    id: &'static str,
    icon: &'static str,
    big: bool,
    /// Some for shuffle and repeat: whether the mode is on.
    on: Option<bool>,
    enabled: bool,
    tooltip: Option<&'static str>,
}

impl TransportButton {
    fn mode(mut self, on: bool) -> Self {
        self.on = Some(on);
        self
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn tooltip(mut self, tooltip: &'static str) -> Self {
        self.tooltip = Some(tooltip);
        self
    }

    fn build(self) -> Stateful<Div> {
        let size = if self.big { 44. } else { 32. };
        let on = self.on.unwrap_or(false);
        let color = match self.on {
            _ if !self.enabled => p::faint(),
            Some(true) => p::accent(),
            Some(false) => p::muted(),
            None => p::text(),
        };
        let enabled = self.enabled;
        let tooltip = self.tooltip;
        div()
            .id(self.id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(6.))
            .text_color(color)
            .when(enabled, |d| {
                d.cursor_pointer().hover(move |d| if on { d.bg(p::hover()) } else { d.bg(p::hover()).text_color(p::text()) })
            })
            .child(Icon::empty().path(self.icon).size(px(if self.big { 22. } else { 17. })))
            .when(on, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(if self.big { 3. } else { 2. }))
                        .left(relative(0.5))
                        .ml(px(-2.))
                        .size(px(4.))
                        .rounded_full()
                        .bg(p::accent()),
                )
            })
            .when_some(tooltip, |d, tooltip| d.tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx)))
    }
}

/// An on/off switch: a pill with a round knob that sits exactly in the middle of its
/// height and slides across when switched.
#[derive(IntoElement)]
struct AppSwitch {
    id: ElementId,
    checked: bool,
    on_click: Option<Rc<dyn Fn(&bool, &mut Window, &mut App)>>,
}

thread_local! {
    /// Switches that were clicked, which slide; the others are drawn in place right away.
    static SWITCHED: RefCell<std::collections::HashSet<String>> = RefCell::default();
}

impl AppSwitch {
    fn new(id: impl Into<ElementId>) -> Self {
        Self { id: id.into(), checked: false, on_click: None }
    }

    fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    /// Called with the new state.
    fn on_click(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for AppSwitch {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        const WIDTH: f32 = 36.;
        const HEIGHT: f32 = 20.;
        const PAD: f32 = 2.;
        const KNOB: f32 = HEIGHT - 2. * PAD;
        const TRAVEL: f32 = WIDTH - KNOB - 2. * PAD;
        let checked = self.checked;
        let key = format!("{:?}", self.id);
        let slides = SWITCHED.with_borrow(|set| set.contains(&key));
        let knob_color = if checked { p::on_accent() } else { rgb(0xffffff) };
        let knob = move |k: f32| {
            div()
                .absolute()
                .top(px(PAD))
                .left(px(PAD + TRAVEL * k))
                .size(px(KNOB))
                .rounded_full()
                .bg(knob_color)
                .shadow_sm()
        };
        let on_click = self.on_click.clone();
        div()
            .id(self.id.clone())
            .relative()
            .flex_none()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .rounded_full()
            .cursor_pointer()
            .bg(if checked { p::accent() } else { p::border_strong() })
            .map(|d| {
                if slides {
                    d.child(div().absolute().top_0().left_0().size_full().with_animation(
                        ElementId::Name(format!("{key}-{checked}").into()),
                        Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                        move |d, t| d.child(knob(if checked { t } else { 1. - t })),
                    ))
                } else {
                    d.child(knob(if checked { 1. } else { 0. }))
                }
            })
            .on_click(move |_, window, cx| {
                SWITCHED.with_borrow_mut(|set| set.insert(key.clone()));
                if let Some(handler) = &on_click {
                    handler(&!checked, window, cx);
                }
            })
    }
}

/// A round button in the title bar, as big as the account photo next to it.
fn title_button(id: &'static str, icon: IconName, enabled: bool, tooltip: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(34.))
        .rounded(px(6.))
        .text_color(if enabled { p::muted() } else { p::faint() })
        .when(!enabled, |d| d.opacity(0.6))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p::hover()).text_color(p::text())))
        .child(Icon::new(icon).size(px(18.)))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
}

/// A row of choices in a well, the chosen one raised like a card.
fn segmented(segments: impl IntoIterator<Item = AnyElement>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_0p5()
        .p(px(3.))
        .rounded_lg()
        .bg(p::wash(0x08))
        .border_1()
        .border_color(p::border())
        .children(segments)
}

fn segment(id: SharedString, label: &'static str, selected: bool) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .h(px(28.))
        .flex()
        .items_center()
        .rounded_md()
        .text_sm()
        .cursor_pointer()
        .text_color(if selected { p::text() } else { p::muted() })
        .border_1()
        .border_color(rgba(0x00000000))
        .when(selected, |d| d.bg(p::raised()).border_color(p::border()).shadow_sm())
        .when(!selected, |d| d.hover(|d| d.text_color(p::text()).bg(p::hover())))
        .child(label)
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

/// A setting: its name and hint, and its control on the right. Where the text would get
/// narrower than it reads well, the control moves under it instead of squeezing it.
fn settings_row(title: &'static str, hint: &'static str, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_6()
        .gap_y_2p5()
        .px_5()
        .py_3p5()
        .border_t_1()
        .border_color(p::border())
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .flex_1()
                .min_w(px(200.))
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
        0 => i18n::t("gerade eben").into(),
        1..=59 => tr!("vor {minutes} Min.", "{minutes} min ago"),
        _ => tr!("vor {} Std.", "{} h ago", minutes / 60),
    }
}

/// `2026-11-27` as `27.11.2026`.
fn german_date(iso: &str) -> String {
    let parts: Vec<&str> = iso.split('-').collect();
    match parts.as_slice() {
        [year, month, day] => tr!("{day}.{month}.{year}", "{year}-{month}-{day}"),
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

/// Whether a tile's song is the one in the player, and whether it plays.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TileState {
    Idle,
    Paused,
    Playing,
}

/// A card on a shelf. Artists are round and centered; songs show a play button on hover;
/// albums and playlists are square. The subtitle starts with what it is.
fn tile(id: ElementId, thumbnail: Option<String>, title: String, subtitle: String, kind: TileKind, state: TileState) -> Stateful<Div> {
    sized_tile(id, thumbnail, title, subtitle, kind, state, TILE_COVER)
}

/// The cover of a tile at its usual size.
const TILE_COVER: f32 = 156.;
/// Queue, lyrics and related songs all open to this width.
const SIDE_PANEL_WIDTH: f32 = 340.;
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
    state: TileState,
    size: f32,
) -> Stateful<Div> {
    let round = kind == TileKind::Artist;
    let subtitle = div()
        .w_full()
        .text_xs()
        .truncate()
        .when(round, |d| d.text_center())
        .text_color(p::muted())
        .child(kind_subtitle(kind, &subtitle));
    tile_with(id, thumbnail, title, subtitle.into_any_element(), kind, state, size)
}

/// A tile with a subtitle of its own making, such as clickable artists.
fn tile_with(
    id: ElementId,
    thumbnail: Option<String>,
    title: String,
    subtitle: AnyElement,
    kind: TileKind,
    state: TileState,
    size: f32,
) -> Stateful<Div> {
    #[allow(non_snake_case)]
    let SIZE = size;
    let round = kind == TileKind::Artist;
    // Songs show play on hover. The song in the player keeps its button, with the playing
    // sign in it; on hover the sign gives way to pause (or play, while paused).
    let overlay = (kind == TileKind::Song).then(|| {
        let button = div()
            .absolute()
            .right(px(8.))
            .bottom(px(8.))
            .size(px(36.))
            .rounded_full()
            .bg(p::accent())
            .shadow_md()
            .flex()
            .items_center()
            .justify_center();
        if state == TileState::Idle {
            return button
                .invisible()
                .group_hover("tile", |d| d.visible())
                .child(Icon::empty().path("app/play.svg").size_4().text_color(p::frame()));
        }
        button
            .child(div().group_hover("tile", |d| d.invisible()).child(playing_bars_in(state == TileState::Playing, 14., p::frame())))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .invisible()
                    .group_hover("tile", |d| d.visible())
                    .child(
                        Icon::empty()
                            .path(if state == TileState::Playing { "app/pause.svg" } else { "app/play.svg" })
                            .size_4()
                            .text_color(p::frame()),
                    ),
            )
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
                        .text_color(if state == TileState::Idle { p::text() } else { p::accent() })
                        .child(title),
                )
                .child(subtitle),
        )
}

/// A picture as a playlist cover, base64 for the upload: the middle square, at most
/// 1200 px wide, as JPEG. YouTube Music shows covers square.
fn playlist_cover_jpeg(path: &std::path::Path) -> Result<String> {
    use anyhow::Context as _;
    use base64::Engine as _;
    const MAX: u32 = 1200;
    let picture = image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
        .context(i18n::t("Das Bild lässt sich nicht öffnen"))?;
    let side = picture.width().min(picture.height());
    let mut square = picture.crop_imm((picture.width() - side) / 2, (picture.height() - side) / 2, side, side);
    if side > MAX {
        square = square.resize_exact(MAX, MAX, image::imageops::FilterType::Lanczos3);
    }
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90).encode_image(&square.to_rgb8())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(jpeg))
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
        .child(div().text_sm().text_color(p::text()).child(i18n::t("Das hat nicht geklappt.")))
        .child(div().max_w(px(520.)).text_xs().text_color(p::faint()).child(err.to_string()))
        .into_any_element()
}
