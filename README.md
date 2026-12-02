<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="resources/app-icon-dark.svg">
    <img src="resources/app-icon.svg" width="96" height="96" alt="YTM">
  </picture>
</p>

<h1 align="center">YTM</h1>

<p align="center">
  A native YouTube Music app for the desktop.<br>
  Rust and <a href="https://www.gpui.rs">GPUI</a> instead of a browser wrapper: fast, light, calm.
</p>

<p align="center">
  <a href="https://github.com/MosesCommitsFraud/YTM/releases/latest"><b>Download the latest release</b></a>
  ·
  <a href="#build-from-source">Build from source</a>
  ·
  <a href="LICENSE">MIT</a>
</p>

<p align="center">
  <img src="docs/screenshots/home.png" alt="YTM's home page with the player bar">
</p>

## What's in it

- **Native interface.** Every view is the app's own. Starts fast, scrolls smoothly and needs
  a fraction of the memory of the old Electron version.
- **Everything for listening.** Home and Explore, search with suggestions, artist, album and
  playlist pages, a queue, a full-screen player, play next and add to queue.
- **Synced lyrics.** Time-stamped lines from [LRCLIB](https://lrclib.net) that follow along;
  click a line to jump there.
- **Ad blocker** and the other old plugins built in, each with a switch in Settings.
- **Your library in the sidebar.** Liked songs and history on top, then your playlists:
  pin them, reorder them, sort them into folders.
- **Nine themes**, six dark and three light, and an optional tint from the playing song's cover.
- **Downloads** as MP3 with tags and cover, **Discord status**, the Windows media keys,
  notifications, and signed **automatic updates**.
- **German and English.**

Signing in is optional: everything but the library, likes and history works without a Google
account. All screenshots here are taken signed out.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/lyrics.png" alt="A playlist with synced lyrics beside it"></td>
    <td width="50%"><img src="docs/screenshots/full-screen-player.png" alt="The full-screen player with lyrics"></td>
  </tr>
  <tr>
    <td align="center">Synced lyrics next to a playlist</td>
    <td align="center">The full-screen player</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/queue-light.png" alt="A playlist and the queue in the light Creme theme"></td>
    <td><img src="docs/screenshots/settings-themes.png" alt="The theme picker in Settings"></td>
  </tr>
  <tr>
    <td align="center">The queue, in the light <i>Creme</i> theme</td>
    <td align="center">Nine themes</td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/screenshots/settings-mods.png" width="50%" alt="The mods in Settings"></td>
  </tr>
  <tr>
    <td colspan="2" align="center">Mods, each with its own switch</td>
  </tr>
</table>

## Install

| System | Download | Note |
| --- | --- | --- |
| Windows 10/11 | `YTM_<version>_x64-setup.exe` | Windows may warn about an unknown publisher: *More info* → *Run anyway*. `ytm-windows-x64.zip` holds the plain exe. |
| macOS | `YTM_<version>_aarch64.dmg` / `_x64.dmg` | **Experimental.** Not notarized: right-click → *Open* the first time. |
| Linux | `YTM_<version>_amd64.AppImage` | **Experimental.** `chmod +x`, then run it. |

All on the [releases page](https://github.com/MosesCommitsFraud/YTM/releases/latest).
Installed copies update themselves (Settings → Version). Windows is where the app is built and
tested; the macOS and Linux builds come from the same code.

**Coming from 1.x:** version 2 is a rewrite in Rust; 1.x was an Electron wrapper (its code is in
the history before the rewrite) and does not update to 2.x by itself. Install 2.x once, then sign
in to Google again.

## Mods

Ports of the old app's plugins, each with a switch in Settings → Mods & downloads.

| Mod | How |
| --- | --- |
| Ad blocker | Removes the ad schedule (`adPlacements`, `adSlots`, `playerAds`) from the player's data before the page reads it; ads that still play run at 16x, muted, and get skipped. Takes effect after a restart. |
| Autoplay | When the queue ends, the last song's radio is added and playback goes on. |
| Synced lyrics | Time-stamped lines from [LRCLIB](https://lrclib.net), highlighted and scrolled along; click a line to jump there. Falls back to YouTube Music's plain lyrics. |
| Taskbar controls | Previous, play/pause and next in the taskbar preview (Windows). |
| Downloader | Hands the song to [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`winget install yt-dlp`, plus ffmpeg) and saves an MP3 with tags and cover to `Music\YTM`. |

The old age-restriction bypass is not ported: it circumvents YouTube's age check. Signed in
with an adult account, those songs play normally.

## Navigation

| Keys | Effect |
| --- | --- |
| `Alt+←` / `Alt+→`, mouse side buttons | Back / forward |
| `Ctrl+B` | Collapse or expand the sidebar |
| `Ctrl+K` | Search |

Right-click a playlist in the sidebar to pin it or move it; drag it onto a folder or another
playlist. Folders, pins and the order live only in this app (`settings.json`): YouTube Music has
none of them, so they are not synced to the account.

## How it works

The interface is native Rust on [gpui-kit](https://gpui-kit.com). YouTube Music itself runs in
one invisible WebView2 page (`music.youtube.com`), which does three jobs:

- **Sign-in.** The page is shown for the Google sign-in and for YouTube's consent page.
  The session lives in the WebView profile under `%LOCALAPPDATA%\YTM\webview`.
- **Data.** [`bridge.js`](src/bridge.js) calls the same internal endpoints the website
  uses (`youtubei/v1/...`), signed in as the user. [`api.rs`](src/api.rs) turns the
  answers into the app's types.
- **Playback.** The page's own player plays the audio, so signatures, tokens and Premium
  quality keep working. The page is parked outside the window rather than hidden:
  Chromium does not play media in a hidden WebView2.

| File | Role |
| --- | --- |
| [`app.rs`](src/app.rs) | Window, views, queue and player state |
| [`bridge.rs`](src/bridge.rs) / [`bridge.js`](src/bridge.js) | The hidden page and the messages to and from it |
| [`api.rs`](src/api.rs) | Request bodies and response parsing |
| [`media.rs`](src/media.rs) | Media keys and the Windows media overlay |
| [`updater.rs`](src/updater.rs) | Updates from GitHub releases |
| [`instance.rs`](src/instance.rs) | Single instance, data folder and WebView2 profile lock |
| [`settings.rs`](src/settings.rs) | Preferences, folders, pins (`%LOCALAPPDATA%\YTM\settings.json`) |
| [`palette.rs`](src/palette.rs) | Themes, colours and fonts |
| [`i18n.rs`](src/i18n.rs) | German and English texts |

## Build from source

```powershell
cargo run -p ytm
```

Debug switches (environment variables):

| Variable | Effect |
| --- | --- |
| `YTM_DATA_DIR=<folder>` | Keeps settings, session and sign-in in that folder instead of `%LOCALAPPDATA%\YTM`, and runs next to an open YTM. An empty folder gives a fresh, signed-out app (as for the screenshots). |
| `YTM_WEB_VISIBLE=1` | Shows the hidden page in a corner of the window |
| `YTM_SELFTEST=<query>` | Searches, plays the first song muted, jumps near its end and logs what happens |
| `YTM_SELFTEST_KIND=album\|playlist\|artist` | Which search result the self-test opens |
| `YTM_NO_UPDATE=1` | Skips the update check |
| `RUST_LOG=ytm=debug` | More logging |

## Release

Actions → **Release** → **Run workflow** with a version (e.g. `2.1.0`). The workflow sets
the version, tags it and builds signed installers and updates for Windows, macOS and Linux
into a draft release; publishing the draft rolls it out to installed copies. Details, the
signing key and what users get: [`docs/releasing.md`](docs/releasing.md).

The app icon is drawn in code: [`design/app-icon/export_final.py`](design/app-icon/export_final.py)
renders it (with headless Chrome) into [`resources/`](resources).

## License

[MIT](LICENSE) © Moritz Schäfer
