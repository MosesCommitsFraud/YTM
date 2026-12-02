//! The app's languages: German, in which the code is written, and English.
//!
//! Every text a person reads goes through [`t`] (fixed texts) or [`tr!`](crate::tr) (texts
//! with values in them). The German text is the key, so the code stays readable and a text
//! that has no English yet simply shows in German.

use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "de")]
    German,
    #[serde(rename = "en")]
    English,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::German, Language::English];

    /// The language's own name, the same in every language.
    pub fn name(self) -> &'static str {
        match self {
            Language::German => "Deutsch",
            Language::English => "English",
        }
    }

    /// The code YouTube Music takes for the language of its own texts.
    pub fn code(self) -> &'static str {
        match self {
            Language::German => "de",
            Language::English => "en",
        }
    }
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_language(language: Language) {
    ENGLISH.store(language == Language::English, Ordering::Relaxed);
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// A fixed text in the current language.
pub fn t(german: &'static str) -> &'static str {
    if !is_english() {
        return german;
    }
    static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| EN.iter().copied().collect()).get(german).copied().unwrap_or(german)
}

/// A text with values in it, given in both languages: `tr!("{n} Songs", "{n} songs")`.
#[macro_export]
macro_rules! tr {
    ($german:literal, $english:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::is_english() { format!($english $(, $arg)*) } else { format!($german $(, $arg)*) }
    };
}

/// German → English.
const EN: &[(&str, &str)] = &[
    // Pages and navigation
    ("Start", "Home"),
    ("Entdecken", "Explore"),
    ("Bibliothek", "Library"),
    ("Einstellungen", "Settings"),
    ("Lieblingssongs", "Liked songs"),
    ("Verlauf", "History"),
    ("Zuletzt gehört", "Recently played"),
    ("Was dir gefällt", "Your likes"),
    ("Ganze Bibliothek öffnen", "Open the whole library"),
    ("Zurück (Alt+←)", "Back (Alt+←)"),
    ("Vorwärts (Alt+→)", "Forward (Alt+→)"),
    ("Seitenleiste ausklappen (Strg+B)", "Expand sidebar (Ctrl+B)"),
    ("Seitenleiste einklappen (Strg+B)", "Collapse sidebar (Ctrl+B)"),
    ("Songs, Alben, Künstler suchen", "Search songs, albums, artists"),
    ("Für dich", "For you"),
    ("Aktualisieren", "Refresh"),
    ("Neue Vorschläge laden", "Load new suggestions"),
    ("Alle anzeigen", "Show all"),
    ("Zurückblättern", "Page back"),
    ("Weiterblättern", "Page forward"),
    ("Hier ist noch nichts. Hör ein paar Songs, dann füllt sich die Startseite.", "Nothing here yet. Listen to a few songs and the home page fills up."),
    ("Melde dich an, um deine Bibliothek zu sehen.", "Sign in to see your library."),
    ("Melde dich oben rechts an, um deine Playlists zu sehen.", "Sign in at the top right to see your playlists."),
    ("Verbinde mit YouTube Music …", "Connecting to YouTube Music …"),
    ("Das hat nicht geklappt.", "That did not work."),
    ("Keine Songs gefunden.", "No songs found."),
    // Kinds
    ("Song", "Song"),
    ("Songs", "Songs"),
    ("Album", "Album"),
    ("Playlist", "Playlist"),
    ("Künstler", "Artist"),
    ("Liste", "List"),
    // Account and sign-in
    ("Anmelden", "Sign in"),
    ("Mit Google anmelden", "Sign in with Google"),
    ("Google-Konto", "Google account"),
    ("Google-Konto verwalten", "Manage Google account"),
    ("Abmelden", "Sign out"),
    ("Abmelden …", "Signing out …"),
    ("Abbrechen", "Cancel"),
    ("Melde dich mit deinem Google-Konto an. Danach geht es automatisch weiter.", "Sign in with your Google account. The app carries on by itself afterwards."),
    ("YouTube braucht hier einmal deine Auswahl, danach lädt die Musik.", "YouTube needs your choice here once, then the music loads."),
    // Player
    ("Nichts läuft", "Nothing playing"),
    ("Such dir oben einen Song aus", "Pick a song up top"),
    ("Werbung · der Song startet gleich", "Ad · the song starts in a moment"),
    ("Gefällt mir, Teilen und mehr", "Like, share and more"),
    ("Vollbild-Player", "Fullscreen player"),
    ("Verkleinern", "Shrink"),
    ("Zurück zur App (Esc)", "Back to the app (Esc)"),
    ("Zufallswiedergabe: an", "Shuffle: on"),
    ("Zufallswiedergabe: aus", "Shuffle: off"),
    ("Wiederholen: aus", "Repeat: off"),
    ("Wiederholen: ganze Warteschlange", "Repeat: whole queue"),
    ("Wiederholen: dieser Song", "Repeat: this song"),
    ("Ton an", "Unmute"),
    ("Stumm", "Mute"),
    ("Zurück", "Previous"),
    ("Weiter", "Next"),
    ("Abspielen", "Play"),
    ("Pause", "Pause"),
    ("Zufall", "Shuffle"),
    // Queue and lyrics
    ("Warteschlange", "Queue"),
    ("Leeren", "Clear"),
    ("Alles nach dem aktuellen Song entfernen", "Remove everything after the current song"),
    ("Aus der Warteschlange", "Remove from queue"),
    ("Songtext", "Lyrics"),
    ("Ähnliches", "Related"),
    ("Bearbeiten", "Edit"),
    ("Bearbeiten …", "Edit …"),
    ("Löschen", "Delete"),
    ("Löschen …", "Delete …"),
    ("Speichern", "Save"),
    ("Name", "Name"),
    ("Beschreibung", "Description"),
    ("Beschreibung (optional)", "Description (optional)"),
    ("Sichtbarkeit", "Visibility"),
    ("Privat", "Private"),
    ("Nicht gelistet", "Unlisted"),
    ("Öffentlich", "Public"),
    ("Playlist bearbeiten", "Edit playlist"),
    ("Playlist löschen", "Delete playlist"),
    ("Playlist löschen?", "Delete playlist?"),
    ("Playlist gespeichert", "Playlist saved"),
    ("Die Playlist braucht einen Namen", "The playlist needs a name"),
    ("Nur deine eigenen Playlists lassen sich bearbeiten oder löschen.", "Only your own playlists can be edited or deleted."),
    ("Bild ändern", "Change picture"),
    ("Bild ändern …", "Change picture …"),
    ("Bild auswählen", "Choose a picture"),
    ("Eigenes Bild für die Playlist wählen", "Choose your own picture for the playlist"),
    ("Eigenes Bild entfernen", "Remove own picture"),
    ("Eigenes Bild entfernt", "Own picture removed"),
    ("Bild wird hochgeladen …", "Uploading the picture …"),
    ("Bild der Playlist geändert", "Changed the playlist's picture"),
    ("Das Bild lässt sich nicht öffnen", "The picture cannot be opened"),
    ("YouTube Music hat das Bild nicht angenommen", "YouTube Music did not accept the picture"),
    ("YouTube Music hat die Änderung abgelehnt", "YouTube Music refused the change"),
    ("Über den Künstler", "About the artist"),
    ("YouTube Music kennt zu diesem Song nichts Ähnliches.", "YouTube Music has nothing related to this song."),
    ("Spiel einen Song, dann steht hier Ähnliches.", "Play a song to see related music here."),
    ("Quelle: LRCLIB", "Source: LRCLIB"),
    ("Für diesen Song gibt es keinen Songtext.", "There are no lyrics for this song."),
    // Song menu and notices
    ("Als Nächstes spielen", "Play next"),
    ("Als Nächstes eingereiht", "Playing next"),
    ("Zur Warteschlange hinzufügen", "Add to queue"),
    ("Zur Warteschlange hinzugefügt", "Added to queue"),
    ("Song-Radio starten", "Start song radio"),
    ("Herunterladen", "Download"),
    ("Link kopieren", "Copy link"),
    ("Link kopiert", "Link copied"),
    ("Gefällt mir", "Like"),
    ("Anheften", "Pin"),
    ("Lösen", "Unpin"),
    ("Nach oben", "Move up"),
    ("Nach unten", "Move down"),
    ("Gefällt mir entfernen", "Remove like"),
    ("Gefällt mir nicht", "Dislike"),
    ("Gefällt mir nicht entfernen", "Remove dislike"),
    ("Zum Künstler", "Go to artist"),
    ("Zum Album", "Go to album"),
    ("Zu Playlist hinzufügen", "Add to playlist"),
    ("Zu Playlist hinzufügen …", "Add to playlist …"),
    ("Aus dieser Playlist entfernen", "Remove from this playlist"),
    ("Aus der Playlist entfernt", "Removed from the playlist"),
    ("Zum Bewerten bitte anmelden", "Sign in to rate songs"),
    ("Gefällt dir – steht jetzt in deinen Lieblingssongs", "Liked – now in your liked songs"),
    ("Gefällt dir nicht – kommt seltener", "Disliked – you'll hear it less"),
    ("Bewertung entfernt", "Rating removed"),
    ("Für Downloads bitte yt-dlp installieren: winget install yt-dlp", "Downloads need yt-dlp: winget install yt-dlp"),
    ("Schon in den Downloads", "Already downloading"),
    ("Download gestartet", "Download started"),
    ("Update fehlgeschlagen", "Update failed"),
    // Playlists and folders
    ("Neue Playlist", "New playlist"),
    ("Neuer Ordner", "New folder"),
    ("Neuer Ordner …", "New folder …"),
    ("Neue Playlist oder neuer Ordner", "New playlist or folder"),
    ("Name der Playlist", "Playlist name"),
    ("Name des Ordners", "Folder name"),
    ("Playlist suchen oder neu benennen", "Find a playlist or name a new one"),
    ("Zum Anlegen von Playlists bitte anmelden", "Sign in to create playlists"),
    ("Zum Bearbeiten von Playlists bitte anmelden", "Sign in to edit playlists"),
    ("Gib oben einen Namen ein und drück Enter", "Type a name above and press Enter"),
    ("Keine Playlist mit diesem Namen. Enter legt sie neu an.", "No playlist by that name. Enter creates it."),
    ("Schließen (Esc)", "Close (Esc)"),
    ("YouTube Music hat keine Playlist angelegt", "YouTube Music did not create the playlist"),
    ("In Ordner verschieben", "Move to folder"),
    ("Aus dem Ordner nehmen", "Take out of the folder"),
    ("Umbenennen", "Rename"),
    ("Ordner löschen", "Delete folder"),
    ("1 Playlist", "1 playlist"),
    ("Ordner · 1 Playlist", "Folder · 1 playlist"),
    // Settings
    ("Allgemein", "General"),
    ("Darstellung", "Appearance"),
    ("Integrationen", "Integrations"),
    ("Mods & Downloads", "Mods & downloads"),
    ("Version", "Version"),
    ("Konto", "Account"),
    ("Angemeldet. „Gefällt mir“, Playlists und Verlauf gehören zu diesem Konto.", "Signed in. Likes, playlists and history belong to this account."),
    ("Nicht angemeldet. Ohne Konto gibt es Werbung und keine Bibliothek.", "Not signed in. Without an account there are ads and no library."),
    ("Wiedergabe", "Playback"),
    ("Letzte Sitzung fortsetzen", "Resume last session"),
    ("Beim Start mit derselben Warteschlange an derselben Stelle weitermachen.", "Pick up the same queue at the same spot when the app starts."),
    ("Fenster & System", "Window & system"),
    ("Startseite", "Start page"),
    ("Mit welcher Seite die App öffnet.", "The page the app opens on."),
    ("Benachrichtigungen", "Notifications"),
    ("Zeigt den neuen Song, wenn die App im Hintergrund ist.", "Shows the new song while the app is in the background."),
    ("Lautstärke nach Gehör", "Volume by ear"),
    ("Der Regler folgt dem Gehör, statt die Stärke des Signals linear zu stellen: jeder Schritt klingt gleich groß. Wirkt nach einem Neustart.", "The slider follows your ears instead of the signal's strength, so every step sounds the same size. Takes effect after a restart."),
    ("Immer im Vordergrund", "Always on top"),
    ("Das Fenster bleibt über anderen Fenstern.", "The window stays above other windows."),
    ("Mit Windows starten", "Start with Windows"),
    ("Öffnet YTM bei der Anmeldung an Windows.", "Opens YTM when you sign in to Windows."),
    ("Anzeige außerhalb der App", "Outside the app"),
    ("Discord-Status", "Discord status"),
    ("Zeigt in deinem Discord-Profil, welcher Song gerade läuft. Pausiert ist er weg.", "Shows the song that is playing on your Discord profile. Hidden while paused."),
    ("Windows-Mediensteuerung", "Windows media controls"),
    ("Song und Cover im Medien-Overlay von Windows, Medientasten der Tastatur.", "Song and cover in the Windows media overlay, and the keyboard's media keys."),
    ("Hell", "Light"),
    ("Dunkel", "Dark"),
    ("Theme", "Theme"),
    ("Farben und Akzent der App, hell oder dunkel.", "The app's colors and accent, light or dark."),
    ("Sprache", "Language"),
    ("Sprache der App. Die Texte von YouTube Music folgen nach einem Neustart.", "The app's language. YouTube Music's own texts follow after a restart."),
    ("Mods", "Mods"),
    ("Werbeblocker", "Ad blocker"),
    ("Entfernt Werbung aus dem Player, was durchkommt wird übersprungen. Wirkt nach einem Neustart.", "Removes ads from the player and skips any that get through. Takes effect after a restart."),
    ("Autoplay", "Autoplay"),
    ("Spielt nach dem Ende der Warteschlange ähnliche Songs weiter.", "Keeps playing similar songs when the queue ends."),
    ("Synchronisierte Songtexte", "Synced lyrics"),
    ("Zeilen mit Zeitstempeln von LRCLIB, die beim Hören mitlaufen.", "Time-stamped lines from LRCLIB that follow along as you listen."),
    ("Taskleisten-Steuerung", "Taskbar controls"),
    ("Zurück, Play/Pause und Weiter in der Vorschau der Taskleiste.", "Previous, play/pause and next in the taskbar preview."),
    ("Downloads", "Downloads"),
    ("Speicherort", "Location"),
    ("MP3 mit Titel, Künstler, Album und Cover, über yt-dlp.", "MP3 with title, artist, album and cover, via yt-dlp."),
    ("yt-dlp fehlt. Installieren mit: winget install yt-dlp", "yt-dlp is missing. Install it with: winget install yt-dlp"),
    ("Ordner öffnen", "Open folder"),
    ("Ansicht", "View"),
    ("Seitenleiste", "Sidebar"),
    ("Größe der Einträge, Cover und Schrift links.", "Size of the entries, covers and text on the left."),
    ("Kompakt", "Compact"),
    ("Normal", "Normal"),
    ("Groß", "Large"),
    ("Cover-Schimmer", "Cover shimmer"),
    ("Das Cover des laufenden Songs färbt den oberen Rand der Seite leicht ein.", "The playing song's cover gently tints the top of the page."),
    // Updates
    ("Suche nach neuen Versionen …", "Looking for new versions …"),
    ("Die Installation hat nicht geklappt", "The installation did not work"),
    ("Noch nicht geprüft", "Not checked yet"),
    ("Nach Updates suchen", "Check for updates"),
    ("Wird heruntergeladen …", "Downloading …"),
    ("Jetzt neu starten", "Restart now"),
    ("Installiert, wirkt nach dem Neustart.", "Installed, takes effect after a restart."),
    ("Herunterladen und installieren", "Download and install"),
    ("Auf GitHub", "On GitHub"),
    ("Automatisch nach Updates suchen", "Check for updates automatically"),
    ("Beim Start und dann alle sechs Stunden.", "At start and then every six hours."),
    ("Alle Versionen", "All versions"),
    ("Frühere Versionen und ihre Änderungen auf GitHub.", "Earlier versions and their changes on GitHub."),
    ("Releases", "Releases"),
    ("gerade eben", "just now"),
    // Other modules
    ("Auf YouTube Music anhören", "Listen on YouTube Music"),
    ("YouTube Music hat nicht geantwortet", "YouTube Music did not answer"),
    ("yt-dlp ist nicht installiert (winget install yt-dlp)", "yt-dlp is not installed (winget install yt-dlp)"),
    ("yt-dlp ist fehlgeschlagen", "yt-dlp failed"),
];
