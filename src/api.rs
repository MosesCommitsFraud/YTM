//! Requests to YouTube Music's internal API (InnerTube, web client) and the
//! parsing of its responses into the app's own types.
//!
//! The responses are deeply nested renderer trees that change shape between
//! pages, so parsing looks for known renderers anywhere in the tree instead of
//! following fixed paths.

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artists: String,
    pub album: Option<String>,
    pub duration: Option<String>,
    pub thumbnail: Option<String>,
    /// Identifies this entry inside a playlist; needed to remove it again.
    pub set_video_id: Option<String>,
    /// Browse ids of the first artist and of the album, for links to their pages.
    pub artist_id: Option<String>,
    pub album_id: Option<String>,
    /// Every artist with their own page, in order. Empty for songs saved before this existed.
    #[serde(default)]
    pub artist_links: Vec<ArtistLink>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ArtistLink {
    pub name: String,
    pub browse_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CollectionKind {
    Playlist,
    Album,
    Artist,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub browse_id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub kind: CollectionKind,
}

impl Track {
    /// The song on music.youtube.com, to share.
    pub fn share_url(&self) -> String {
        format!("https://music.youtube.com/watch?v={}", self.video_id)
    }

    /// Each artist and their page (if YouTube Music links one).
    pub fn artist_pages(&self) -> Vec<(String, Option<Collection>)> {
        let page = |name: &str, browse_id: Option<String>| {
            browse_id.map(|browse_id| Collection {
                browse_id,
                title: name.to_string(),
                subtitle: String::new(),
                thumbnail: None,
                kind: CollectionKind::Artist,
            })
        };
        if self.artist_links.is_empty() {
            return self
                .artists
                .split(", ")
                .filter(|name| !name.is_empty())
                .enumerate()
                .map(|(ix, name)| (name.to_string(), page(name, if ix == 0 { self.artist_id.clone() } else { None })))
                .collect();
        }
        self.artist_links
            .iter()
            .map(|link| (link.name.clone(), page(&link.name, link.browse_id.clone())))
            .collect()
    }

    pub fn artist_page(&self) -> Option<Collection> {
        Some(Collection {
            browse_id: self.artist_id.clone()?,
            title: self.artists.split(", ").next().unwrap_or_default().to_string(),
            subtitle: String::new(),
            thumbnail: None,
            kind: CollectionKind::Artist,
        })
    }

    pub fn album_page(&self) -> Option<Collection> {
        Some(Collection {
            browse_id: self.album_id.clone()?,
            title: self.album.clone().unwrap_or_default(),
            subtitle: self.artists.clone(),
            thumbnail: self.thumbnail.clone(),
            kind: CollectionKind::Album,
        })
    }
}

impl Collection {
    /// The playlist id (without `VL`) when this collection is a playlist.
    pub fn playlist_id(&self) -> Option<&str> {
        self.browse_id.strip_prefix("VL")
    }

    /// The page on music.youtube.com, to share.
    pub fn share_url(&self) -> String {
        if let Some(list) = self.playlist_id() {
            format!("https://music.youtube.com/playlist?list={list}")
        } else if self.browse_id.starts_with("UC") {
            format!("https://music.youtube.com/channel/{}", self.browse_id)
        } else {
            format!("https://music.youtube.com/browse/{}", self.browse_id)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShelfItem {
    Track(Track),
    Collection(Collection),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    pub title: String,
    pub items: Vec<ShelfItem>,
    /// The page behind the shelf's "More" button: browse id and params.
    pub more: Option<(String, Option<String>)>,
}

#[derive(Clone, Debug, Default)]
pub struct CollectionPage {
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub tracks: Vec<Track>,
    /// Long playlists arrive in pages of about 100 songs.
    pub continuation: Option<Continuation>,
    /// Carousels below the list: an artist's albums and singles, related releases.
    pub shelves: Vec<Shelf>,
    /// A playlist of the signed-in account, which it may edit (name, cover).
    pub owned: bool,
    /// The playlist's description, as its page shows it.
    pub description: String,
    /// Who can see the playlist; known for the account's own playlists.
    pub privacy: Option<Privacy>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Privacy {
    Private,
    Unlisted,
    Public,
}

impl Privacy {
    pub const ALL: [Privacy; 3] = [Privacy::Private, Privacy::Unlisted, Privacy::Public];

    pub fn as_str(self) -> &'static str {
        match self {
            Privacy::Private => "PRIVATE",
            Privacy::Unlisted => "UNLISTED",
            Privacy::Public => "PUBLIC",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Continuation {
    /// Current format: sent back in the request body.
    Command(String),
    /// Older format: sent as query parameters.
    Legacy(String),
}

#[derive(Clone, Debug, Default)]
pub struct SearchResults {
    pub tracks: Vec<Track>,
    pub collections: Vec<Collection>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LikeStatus {
    Like,
    Dislike,
    Indifferent,
}

#[derive(Clone, Debug, Default)]
pub struct WatchNext {
    pub tracks: Vec<Track>,
    pub like_status: Option<LikeStatus>,
    /// Where the song's lyrics can be fetched, if it has any.
    pub lyrics_browse_id: Option<String>,
    /// Where the player's "Related" tab is fetched from.
    pub related_browse_id: Option<String>,
}

/// The player's "Related" tab: songs, playlists and artists like the playing song.
#[derive(Clone, Debug, Default)]
pub struct Related {
    pub shelves: Vec<Shelf>,
    /// "About the artist", when YouTube Music has a text.
    pub about: Option<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lyrics {
    pub text: String,
    pub source: String,
}

// ---- request bodies --------------------------------------------------------

/// Search filter for songs only (same parameter the website sends).
const SONGS_FILTER: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";

pub fn suggestions_request(input: &str) -> (&'static str, Value) {
    ("music/get_search_suggestions", json!({ "input": input }))
}

pub fn search_songs_request(query: &str) -> (&'static str, Value) {
    ("search", json!({ "query": query, "params": SONGS_FILTER }))
}

pub fn search_request(query: &str) -> (&'static str, Value) {
    ("search", json!({ "query": query }))
}

pub fn browse_request(browse_id: &str) -> (&'static str, Value) {
    ("browse", json!({ "browseId": browse_id }))
}

pub fn browse_with_params_request(browse_id: &str, params: Option<&str>) -> (&'static str, Value) {
    let mut body = json!({ "browseId": browse_id });
    if let Some(params) = params {
        body["params"] = json!(params);
    }
    ("browse", body)
}

/// Everything on a shelf's "More" page, whatever its layout.
pub fn parse_shelf_page(response: &Value) -> Vec<ShelfItem> {
    parse_items(response)
}

pub fn home_request() -> (&'static str, Value) {
    browse_request("FEmusic_home")
}

pub fn explore_request() -> (&'static str, Value) {
    browse_request("FEmusic_explore")
}

pub const HISTORY_ID: &str = "FEmusic_history";
pub const LIKED_SONGS_ID: &str = "VLLM";

/// Every song on a page, across all of its sections (the history has one per day).
pub fn parse_all_tracks(response: &Value) -> Vec<Track> {
    tracks(parse_items(response))
}

pub fn library_playlists_request() -> (&'static str, Value) {
    browse_request("FEmusic_liked_playlists")
}

/// Up-next list. Without a playlist this is the song's radio.
pub fn next_request(video_id: &str, playlist_id: Option<&str>) -> (&'static str, Value) {
    let playlist = playlist_id
        .map(str::to_string)
        .unwrap_or_else(|| format!("RDAMVM{video_id}"));
    (
        "next",
        json!({
            "videoId": video_id,
            "playlistId": playlist,
            "isAudioOnly": true,
            "enablePersistentPlaylistPanel": true,
        }),
    )
}

pub fn continuation_request(continuation: &Continuation) -> (String, Value) {
    match continuation {
        Continuation::Command(token) => ("browse".into(), json!({ "continuation": token })),
        Continuation::Legacy(token) => (format!("browse?ctoken={token}&continuation={token}&type=next"), json!({})),
    }
}

pub fn create_playlist_request(title: &str, video_id: Option<&str>) -> (&'static str, Value) {
    let mut body = json!({ "title": title, "description": "", "privacyStatus": "PRIVATE" });
    if let Some(video_id) = video_id {
        body["videoIds"] = json!([video_id]);
    }
    ("playlist/create", body)
}

/// Where a playlist's own cover picture is uploaded to, in the page's origin.
pub const PLAYLIST_IMAGE_UPLOAD: &str = "/playlist_image_upload/playlist_custom_thumbnail";

fn custom_thumbnail_key() -> Value {
    json!({ "type": "PLAYLIST_IMAGE_TYPE_CUSTOM_THUMBNAIL", "name": "studio_square_thumbnail" })
}

/// Makes an uploaded picture (its `encryptedBlobId`) the playlist's cover.
pub fn set_playlist_cover_request(playlist_id: &str, blob_id: &str) -> (&'static str, Value) {
    (
        "browse/edit_playlist",
        json!({
            "playlistId": playlist_id,
            "actions": [{
                "action": "ACTION_SET_CUSTOM_THUMBNAIL",
                "addedCustomThumbnail": { "imageKey": custom_thumbnail_key(), "playlistScottyEncryptedBlobId": blob_id },
            }],
        }),
    )
}

/// Goes back to the cover YouTube Music makes from the songs.
pub fn remove_playlist_cover_request(playlist_id: &str) -> (&'static str, Value) {
    (
        "browse/edit_playlist",
        json!({
            "playlistId": playlist_id,
            "actions": [{ "action": "ACTION_REMOVE_CUSTOM_THUMBNAIL", "deletedCustomThumbnail": custom_thumbnail_key() }],
        }),
    )
}

/// Renames a playlist and sets its description and who can see it.
pub fn edit_playlist_request(playlist_id: &str, title: &str, description: &str, privacy: Privacy) -> (&'static str, Value) {
    (
        "browse/edit_playlist",
        json!({
            "playlistId": playlist_id,
            "actions": [
                { "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": title },
                { "action": "ACTION_SET_PLAYLIST_DESCRIPTION", "playlistDescription": description },
                { "action": "ACTION_SET_PLAYLIST_PRIVACY", "playlistPrivacy": privacy.as_str() },
            ],
        }),
    )
}

pub fn delete_playlist_request(playlist_id: &str) -> (&'static str, Value) {
    ("playlist/delete", json!({ "playlistId": playlist_id }))
}

/// Whether an edit_playlist call went through.
pub fn edit_succeeded(response: &Value) -> bool {
    response.get("status").and_then(Value::as_str).is_none_or(|status| status == "STATUS_SUCCEEDED")
}

pub fn parse_created_playlist(response: &Value) -> Option<String> {
    response.get("playlistId").and_then(Value::as_str).map(str::to_string)
}

/// The signed-in Google account, as the website's account menu shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    pub name: String,
    pub handle: String,
    pub photo: Option<String>,
}

pub fn account_request() -> (&'static str, Value) {
    ("account/account_menu", json!({}))
}

pub fn parse_account(response: &Value) -> Option<Account> {
    let header = first(response, "activeAccountHeaderRenderer")?;
    let name = text(header.get("accountName"));
    if name.is_empty() {
        return None;
    }
    Some(Account {
        name,
        handle: text(header.get("channelHandle")),
        photo: header.get("accountPhoto").and_then(thumbnail),
    })
}

/// Likes, dislikes or clears the rating of a song.
pub fn rate_request(video_id: &str, status: LikeStatus) -> (&'static str, Value) {
    let endpoint = match status {
        LikeStatus::Like => "like/like",
        LikeStatus::Dislike => "like/dislike",
        LikeStatus::Indifferent => "like/removelike",
    };
    (endpoint, json!({ "target": { "videoId": video_id } }))
}

pub fn add_to_playlist_request(playlist_id: &str, video_id: &str) -> (&'static str, Value) {
    (
        "browse/edit_playlist",
        json!({
            "playlistId": playlist_id,
            "actions": [{ "action": "ACTION_ADD_VIDEO", "addedVideoId": video_id, "dedupeOption": "DEDUPE_OPTION_SKIP" }],
        }),
    )
}

pub fn remove_from_playlist_request(playlist_id: &str, track: &Track) -> Option<(&'static str, Value)> {
    let set_video_id = track.set_video_id.as_deref()?;
    Some((
        "browse/edit_playlist",
        json!({
            "playlistId": playlist_id,
            "actions": [{ "action": "ACTION_REMOVE_VIDEO", "setVideoId": set_video_id, "removedVideoId": track.video_id }],
        }),
    ))
}

// ---- tree helpers ----------------------------------------------------------

/// Every value stored under `key`, anywhere in the tree, in document order.
fn find_all<'a>(value: &'a Value, key: &str, out: &mut Vec<&'a Value>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key {
                    out.push(v);
                } else {
                    find_all(v, key, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                find_all(item, key, out);
            }
        }
        _ => {}
    }
}

fn all<'a>(value: &'a Value, key: &str) -> Vec<&'a Value> {
    let mut out = Vec::new();
    find_all(value, key, &mut out);
    out
}

fn first<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            if let Some(v) = map.get(key) {
                return Some(v);
            }
            map.values().find_map(|v| first(v, key))
        }
        Value::Array(items) => items.iter().find_map(|v| first(v, key)),
        _ => None,
    }
}

fn path<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().try_fold(value, |v, key| match key.parse::<usize>() {
        Ok(index) => v.get(index),
        Err(_) => v.get(*key),
    })
}

fn str_at(value: &Value, keys: &[&str]) -> Option<String> {
    path(value, keys)?.as_str().map(str::to_string)
}

/// The text of a `{ runs: [...] }` or `{ simpleText }` object.
fn text(value: Option<&Value>) -> String {
    let Some(value) = value else { return String::new() };
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        return simple.to_string();
    }
    value
        .get("runs")
        .and_then(Value::as_array)
        .map(|runs| {
            runs.iter()
                .filter_map(|run| run.get("text").and_then(Value::as_str))
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// The largest thumbnail below `value`.
fn thumbnail(value: &Value) -> Option<String> {
    let thumbnails = first(value, "thumbnails")?.as_array()?;
    thumbnails
        .iter()
        .max_by_key(|t| t.get("width").and_then(Value::as_u64).unwrap_or(0))
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(|url| {
            if url.starts_with("//") {
                format!("https:{url}")
            } else {
                url.to_string()
            }
        })
}

fn page_type(endpoint: &Value) -> Option<&str> {
    first(endpoint, "pageType")?.as_str()
}

fn kind_of(page_type: Option<&str>) -> CollectionKind {
    match page_type {
        Some("MUSIC_PAGE_TYPE_PLAYLIST") => CollectionKind::Playlist,
        Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK") => CollectionKind::Album,
        Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => CollectionKind::Artist,
        _ => CollectionKind::Other,
    }
}

fn is_duration(text: &str) -> bool {
    let parts: Vec<&str> = text.split(':').collect();
    parts.len() >= 2 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
}

/// Words the website puts in front of subtitles in mixed lists.
const TYPE_WORDS: &[&str] = &["Song", "Video", "Episode", "Titel", "Single", "EP", "Album", "Playlist"];

#[derive(Default)]
struct Byline {
    artists: String,
    album: Option<String>,
    duration: Option<String>,
    artist_id: Option<String>,
    album_id: Option<String>,
    artist_links: Vec<ArtistLink>,
}

/// Splits subtitle runs ("Artist • Album • 3:45") into artists, album and duration.
fn split_byline(runs: &[&Value]) -> Byline {
    let mut artists = Vec::new();
    let mut byline = Byline::default();
    for run in runs {
        let Some(t) = run.get("text").and_then(Value::as_str) else { continue };
        let t = t.trim();
        if t.is_empty() || t == "•" || t == "&" || t == "," {
            continue;
        }
        let endpoint = run.get("navigationEndpoint");
        let browse_id = || endpoint.and_then(|e| str_at(e, &["browseEndpoint", "browseId"]));
        match endpoint.and_then(page_type) {
            Some("MUSIC_PAGE_TYPE_ALBUM") => {
                byline.album = Some(t.to_string());
                byline.album_id = browse_id();
            }
            Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                if byline.artist_id.is_none() {
                    byline.artist_id = browse_id();
                }
                byline.artist_links.push(ArtistLink {
                    name: t.to_string(),
                    browse_id: browse_id(),
                });
                artists.push(t.to_string());
            }
            _ if is_duration(t) => byline.duration = Some(t.to_string()),
            _ if endpoint.is_none() && artists.is_empty() && !TYPE_WORDS.contains(&t) && !t.contains("views") && !t.contains("Aufrufe") && !t.chars().all(|c| c.is_ascii_digit()) => {
                // Artists without a channel link are plain text.
                byline.artist_links.push(ArtistLink {
                    name: t.to_string(),
                    browse_id: None,
                });
                artists.push(t.to_string());
            }
            _ => {}
        }
    }
    byline.artists = artists.join(", ");
    byline
}

fn runs_of(value: Option<&Value>) -> Vec<&Value> {
    value
        .and_then(|v| v.get("runs"))
        .and_then(Value::as_array)
        .map(|runs| runs.iter().collect())
        .unwrap_or_default()
}

// ---- renderers -------------------------------------------------------------

fn flex_column(item: &Value, index: usize) -> Option<&Value> {
    path(item, &["flexColumns", &index.to_string(), "musicResponsiveListItemFlexColumnRenderer", "text"])
}

/// A row in a list: song, video, album, artist or playlist.
fn parse_list_item(item: &Value) -> Option<ShelfItem> {
    let title_text = flex_column(item, 0);
    let title = text(title_text);
    if title.is_empty() {
        return None;
    }
    let video_id = str_at(item, &["playlistItemData", "videoId"])
        .or_else(|| {
            first(item.get("overlay").unwrap_or(&Value::Null), "watchEndpoint")
                .and_then(|w| w.get("videoId"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .or_else(|| {
            runs_of(title_text)
                .first()
                .and_then(|r| path(r, &["navigationEndpoint", "watchEndpoint", "videoId"]))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let thumb = item.get("thumbnail").and_then(thumbnail);

    if let Some(video_id) = video_id {
        let mut runs = Vec::new();
        for index in 1..item.get("flexColumns").and_then(Value::as_array).map_or(0, Vec::len) {
            runs.extend(runs_of(flex_column(item, index)));
        }
        let mut byline = split_byline(&runs);
        if byline.duration.is_none() {
            byline.duration = path(item, &["fixedColumns", "0", "musicResponsiveListItemFixedColumnRenderer", "text"])
                .map(|t| text(Some(t)))
                .filter(|t| !t.is_empty());
        }
        return Some(ShelfItem::Track(Track {
            video_id,
            title,
            artists: byline.artists,
            album: byline.album,
            duration: byline.duration,
            thumbnail: thumb,
            set_video_id: str_at(item, &["playlistItemData", "playlistSetVideoId"]),
            artist_id: byline.artist_id,
            album_id: byline.album_id,
            artist_links: byline.artist_links.clone(),
        }));
    }

    let endpoint = item.get("navigationEndpoint")?;
    let browse_id = str_at(endpoint, &["browseEndpoint", "browseId"])?;
    let subtitle = (1..3)
        .map(|i| text(flex_column(item, i)))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Some(ShelfItem::Collection(Collection {
        browse_id,
        title,
        subtitle,
        thumbnail: thumb,
        kind: kind_of(page_type(endpoint)),
    }))
}

/// A tile in a carousel or grid.
fn parse_two_row_item(item: &Value) -> Option<ShelfItem> {
    let title = text(item.get("title"));
    let subtitle_runs = runs_of(item.get("subtitle"));
    let thumb = item.get("thumbnailRenderer").and_then(thumbnail);
    let endpoint = item.get("navigationEndpoint")?;

    if let Some(watch) = endpoint.get("watchEndpoint") {
        let video_id = watch.get("videoId")?.as_str()?.to_string();
        let byline = split_byline(&subtitle_runs);
        return Some(ShelfItem::Track(Track {
            video_id,
            title,
            artists: if byline.artists.is_empty() { text(item.get("subtitle")) } else { byline.artists },
            album: byline.album,
            duration: byline.duration,
            thumbnail: thumb,
            set_video_id: None,
            artist_id: byline.artist_id,
            album_id: byline.album_id,
            artist_links: byline.artist_links.clone(),
        }));
    }

    let browse_id = str_at(endpoint, &["browseEndpoint", "browseId"])?;
    Some(ShelfItem::Collection(Collection {
        browse_id,
        title,
        subtitle: text(item.get("subtitle")),
        thumbnail: thumb,
        kind: kind_of(page_type(endpoint)),
    }))
}

fn parse_items(value: &Value) -> Vec<ShelfItem> {
    let mut items = Vec::new();
    collect_items(value, &mut items);
    items
}

fn collect_items(value: &Value, out: &mut Vec<ShelfItem>) {
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                match key.as_str() {
                    "musicResponsiveListItemRenderer" => out.extend(parse_list_item(v)),
                    "musicTwoRowItemRenderer" => out.extend(parse_two_row_item(v)),
                    _ => collect_items(v, out),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|v| collect_items(v, out)),
        _ => {}
    }
}

fn tracks(items: Vec<ShelfItem>) -> Vec<Track> {
    items
        .into_iter()
        .filter_map(|item| match item {
            ShelfItem::Track(track) => Some(track),
            _ => None,
        })
        .collect()
}

fn collections(items: Vec<ShelfItem>) -> Vec<Collection> {
    items
        .into_iter()
        .filter_map(|item| match item {
            ShelfItem::Collection(c) => Some(c),
            _ => None,
        })
        .collect()
}

// ---- response parsers ------------------------------------------------------

pub fn parse_suggestions(response: &Value) -> Vec<String> {
    let mut out: Vec<String> = all(response, "searchSuggestionRenderer")
        .into_iter()
        .map(|s| text(s.get("suggestion")))
        .filter(|s| !s.is_empty())
        .collect();
    out.dedup();
    out
}

pub fn parse_search(songs: &Value, all_results: &Value) -> SearchResults {
    let mut collections = collections(parse_items(all_results));
    collections.retain(|c| c.kind != CollectionKind::Other);
    SearchResults {
        tracks: tracks(parse_items(songs)),
        collections,
    }
}

/// The token for the next part of the start page, which YouTube Music loads while you scroll.
pub fn home_continuation(response: &Value) -> Option<Continuation> {
    let list = first(response, "sectionListContinuation").or_else(|| first(response, "sectionListRenderer"))?;
    // Only the list's own token: carousels inside it do not page.
    let own = list
        .get("continuations")
        .map(|c| json!({ "continuations": c }))
        .or_else(|| {
            list.get("contents")
                .and_then(Value::as_array)
                .and_then(|items| items.last())
                .filter(|item| item.get("continuationItemRenderer").is_some())
                .cloned()
        })?;
    find_continuation(&own)
}

pub fn parse_home(response: &Value) -> Vec<Shelf> {
    all(response, "musicCarouselShelfRenderer")
        .into_iter()
        .filter_map(|shelf| {
            let header = shelf.get("header")?;
            let title = text(first(header, "title"));
            let items = parse_items(shelf.get("contents")?);
            let more = first(header, "moreContentButton")
                .and_then(|button| first(button, "browseEndpoint"))
                .and_then(|endpoint| {
                    let id = endpoint.get("browseId")?.as_str()?.to_string();
                    let params = endpoint.get("params").and_then(Value::as_str).map(str::to_string);
                    Some((id, params))
                });
            (!items.is_empty()).then_some(Shelf { title, items, more })
        })
        .collect()
}

pub fn parse_library_playlists(response: &Value) -> Vec<Collection> {
    let mut list = collections(parse_items(response));
    // The grid starts with a "New playlist" tile that has no playlist behind it.
    list.retain(|c| c.browse_id.starts_with("VL"));
    list
}

pub fn parse_collection(response: &Value) -> CollectionPage {
    let header = first(response, "musicResponsiveHeaderRenderer")
        .or_else(|| first(response, "musicDetailHeaderRenderer"))
        .or_else(|| first(response, "musicImmersiveHeaderRenderer"));
    let (title, subtitle, thumb) = match header {
        Some(h) => (
            text(h.get("title")),
            [text(h.get("straplineTextOne")), text(h.get("subtitle")), text(h.get("secondSubtitle"))]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
            thumbnail(h),
        ),
        None => Default::default(),
    };

    // Only the main list: suggestion shelves below a playlist use the same renderer.
    let list = first(response, "musicPlaylistShelfRenderer")
        .or_else(|| first(response, "musicShelfRenderer"))
        .unwrap_or(response);
    let mut tracks = tracks(parse_items(list));
    // Album rows have no cover of their own.
    for track in &mut tracks {
        if track.thumbnail.is_none() {
            track.thumbnail = thumb.clone();
        }
        if track.album.is_none() && header.is_some() && first(response, "musicPlaylistShelfRenderer").is_none() {
            track.album = Some(title.clone());
        }
    }
    CollectionPage {
        title,
        subtitle,
        thumbnail: thumb,
        tracks,
        continuation: find_continuation(list),
        shelves: parse_home(response),
        owned: first(response, "musicEditablePlaylistDetailHeaderRenderer").is_some(),
        description: header
            .and_then(|h| first(h, "musicDescriptionShelfRenderer"))
            .map(|shelf| text(shelf.get("description")))
            .unwrap_or_default(),
        privacy: first(response, "musicPlaylistEditHeaderRenderer")
            .and_then(|h| h.get("privacy"))
            .and_then(Value::as_str)
            .and_then(Privacy::parse),
    }
}

fn find_continuation(value: &Value) -> Option<Continuation> {
    if let Some(token) = first(value, "continuationItemRenderer")
        .and_then(|c| first(c, "continuationCommand"))
        .and_then(|c| c.get("token"))
        .and_then(Value::as_str)
    {
        return Some(Continuation::Command(token.to_string()));
    }
    first(value, "nextContinuationData")
        .and_then(|c| c.get("continuation"))
        .and_then(Value::as_str)
        .map(|token| Continuation::Legacy(token.to_string()))
}

/// The next page of a playlist: its songs and the token for the page after it.
pub fn parse_continuation(response: &Value) -> (Vec<Track>, Option<Continuation>) {
    let page = first(response, "appendContinuationItemsAction")
        .or_else(|| first(response, "continuationContents"))
        .unwrap_or(response);
    (tracks(parse_items(page)), find_continuation(page))
}

pub fn parse_next(response: &Value) -> WatchNext {
    let tracks = all(response, "playlistPanelVideoRenderer")
        .into_iter()
        .filter_map(|item| {
            let video_id = item.get("videoId")?.as_str()?.to_string();
            let byline = split_byline(&runs_of(item.get("longBylineText")));
            Some(Track {
                video_id,
                title: text(item.get("title")),
                artists: if byline.artists.is_empty() { text(item.get("shortBylineText")) } else { byline.artists },
                album: byline.album,
                duration: Some(text(item.get("lengthText"))).filter(|t| !t.is_empty()),
                thumbnail: thumbnail(item),
                set_video_id: None,
                artist_id: byline.artist_id,
                album_id: byline.album_id,
                artist_links: byline.artist_links.clone(),
            })
        })
        .collect();
    let like_status = first(response, "likeButtonRenderer")
        .and_then(|b| b.get("likeStatus"))
        .and_then(Value::as_str)
        .map(|s| match s {
            "LIKE" => LikeStatus::Like,
            "DISLIKE" => LikeStatus::Dislike,
            _ => LikeStatus::Indifferent,
        });
    let tab = |prefix: &str| {
        all(response, "browseEndpoint")
            .into_iter()
            .filter_map(|e| e.get("browseId").and_then(Value::as_str))
            .find(|id| id.starts_with(prefix))
            .map(str::to_string)
    };
    WatchNext {
        tracks,
        like_status,
        lyrics_browse_id: tab("MPLYt"),
        related_browse_id: tab("MPTRt"),
    }
}

pub fn parse_related(response: &Value) -> Related {
    let about = first(response, "musicDescriptionShelfRenderer").and_then(|shelf| {
        let body = text(shelf.get("description"));
        let title = text(shelf.get("header"));
        (!body.is_empty()).then_some((title, body))
    });
    Related { shelves: parse_home(response), about }
}

pub fn parse_lyrics(response: &Value) -> Option<Lyrics> {
    let shelf = first(response, "musicDescriptionShelfRenderer")?;
    let text = text(shelf.get("description"));
    (!text.is_empty()).then(|| Lyrics {
        text,
        source: self::text(shelf.get("footer")),
    })
}

pub fn format_time(seconds: f64) -> String {
    let total = seconds.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byline_split() {
        let runs = json!([
            { "text": "Daft Punk", "navigationEndpoint": { "browseEndpoint": { "browseId": "UC_artist", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ARTIST" } } } } },
            { "text": " • " },
            { "text": "Discovery", "navigationEndpoint": { "browseEndpoint": { "browseId": "MPRE_album", "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_ALBUM" } } } } },
            { "text": " • " },
            { "text": "5:20" }
        ]);
        let runs: Vec<&Value> = runs.as_array().unwrap().iter().collect();
        let byline = split_byline(&runs);
        assert_eq!(byline.artists, "Daft Punk");
        assert_eq!(byline.album.as_deref(), Some("Discovery"));
        assert_eq!(byline.duration.as_deref(), Some("5:20"));
        assert_eq!(byline.artist_id.as_deref(), Some("UC_artist"));
        assert_eq!(byline.album_id.as_deref(), Some("MPRE_album"));
        assert_eq!(byline.artist_links.len(), 1);
        assert_eq!(byline.artist_links[0].browse_id.as_deref(), Some("UC_artist"));
    }

    #[test]
    fn time_format() {
        assert_eq!(format_time(65.4), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
    }
}
