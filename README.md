# YTM

A YouTube Music desktop app for Windows with a native [GPUI](https://www.gpui.rs) interface,
built on [gpui-kit](https://gpui-kit.com). Ad blocking, synced lyrics, downloads, playlist
folders, Discord status and the Windows media keys are built in. German and English.

[Download the latest release](https://github.com/MosesCommitsFraud/YTM/releases/latest)

Version 2 is a rewrite in Rust. Versions 1.x were an Electron wrapper; their code is in the
history before the rewrite.

## How it works

The interface is native Rust. YouTube Music itself runs in one invisible WebView2 page
(`music.youtube.com`), which does three jobs:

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
| [`instance.rs`](src/instance.rs) | Single instance and WebView2 profile lock |
| [`settings.rs`](src/settings.rs) | Volume, shuffle, repeat (`%LOCALAPPDATA%\YTM\settings.json`) |
| [`palette.rs`](src/palette.rs) | Colours and fonts |
| [`i18n.rs`](src/i18n.rs) | German and English texts |

## Mods

Ports of the old app's plugins, each with a switch in Settings → Mods.

| Mod | How |
| --- | --- |
| Ad blocker | Removes the ad schedule (`adPlacements`, `adSlots`, `playerAds`) from the player's data before the page reads it; ads that still play run at 16x, muted, and get skipped. Takes effect after a restart. |
| Autoplay | When the queue ends, the last song's radio is added and playback goes on. |
| Synced lyrics | Time-stamped lines from [LRCLIB](https://lrclib.net), highlighted and scrolled along; click a line to jump there. Falls back to YouTube Music's plain lyrics. |
| Taskbar controls | Previous, play/pause and next in the taskbar preview (Windows). |
| Downloader | Hands the song to [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`winget install yt-dlp`, plus ffmpeg) and saves an MP3 with tags and cover to `Music\YTM`. |

Signing in is optional: everything but the library, likes and history works without a Google account.

The old age-restriction bypass is not ported: it circumvents YouTube's age check. Signed in
with an adult account, those songs play normally.

## Navigation

| Keys | Effect |
| --- | --- |
| `Alt+←` / `Alt+→`, mouse side buttons | Back / forward |
| `Ctrl+B` | Collapse or expand the sidebar |
| `Ctrl+K` | Search |

Playlist folders live only in this app (`settings.json`): YouTube Music has no folders, so
they are not synced to the account. Drag a playlist onto a folder, or use its context menu.

## Run

```powershell
cargo run -p ytm
```

Debug switches (environment variables):

| Variable | Effect |
| --- | --- |
| `YTM_WEB_VISIBLE=1` | Shows the hidden page in a corner of the window |
| `YTM_SELFTEST=<query>` | Searches, plays the first song muted, jumps near its end and logs what happens |
| `YTM_SELFTEST_KIND=album\|playlist\|artist` | Which search result the self-test opens |
| `YTM_NO_UPDATE=1` | Skips the update check |
| `RUST_LOG=ytm=debug` | More logging |

## Release

1. Raise `version` in [`Cargo.toml`](Cargo.toml), for example to `2.0.0-alpha.2`.
2. Commit, then tag and push: `git tag v2.0.0-alpha.2` and `git push origin v2.0.0-alpha.2`.

The [release workflow](../../.github/workflows/release.yml) builds `ytm.exe`, uploads
`ytm-windows-x64.zip` and marks versions with a `-` suffix as pre-releases. Running apps
find the release within six hours (or at their next start), download it, replace their
executable and offer a restart.

The app icon is drawn in code: [`design/app-icon/export_final.py`](design/app-icon/export_final.py)
renders it (with headless Chrome) into [`resources/`](resources).

## License

[MIT](LICENSE)
