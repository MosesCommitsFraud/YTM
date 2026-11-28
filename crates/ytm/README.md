# YTM 2 (native)

A YouTube Music desktop app with a native [GPUI](https://www.gpui.rs) interface, built on
[gpui-kit](https://gpui-kit.com). It replaces the Electron wrapper in the repository root.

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
