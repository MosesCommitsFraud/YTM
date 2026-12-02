// Injected into the hidden music.youtube.com page. It is the only place that
// touches the YouTube Music website: the native app talks to it through
// `window.__ytm` (Rust -> page) and `window.ipc.postMessage` (page -> Rust).
(() => {
  if (window.__ytm) return;

  const post = (msg) => {
    try {
      window.ipc.postMessage(JSON.stringify(msg));
    } catch (_) {}
  };

  if (location.hostname !== "music.youtube.com") {
    // Login, consent and other Google pages: only report where we are.
    const report = () => {
      post({ type: "page", host: location.hostname, url: location.href });
      // Self-test: press "Reject all" on the consent page (its first form's button).
      const config = window.__ytmConfig || {};
      if (config.declineConsent && location.hostname.startsWith("consent.")) {
        const button = document.querySelector("form[action*='save'] button, form button");
        if (button) button.click();
      }
    };
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", report);
    } else {
      report();
    }
    return;
  }

  // The app owns media keys and the Windows media overlay. If the page registered its own
  // media session, "next" there would follow YouTube's queue instead of the app's.
  try {
    const session = navigator.mediaSession;
    if (session) {
      session.setActionHandler = () => {};
      Object.defineProperty(session, "metadata", { configurable: true, get: () => null, set: () => {} });
      Object.defineProperty(session, "playbackState", { configurable: true, get: () => "none", set: () => {} });
    }
  } catch (_) {}

  // Settings from the app; `window.__ytmConfig` is set by a script that runs first.
  const app = () => window.__ytmConfig || {};

  // ---- ad blocker (mod) ------------------------------------------------------
  // Removes the ad schedule from the player's data before the page reads it, the same
  // way content blockers' "json-prune" does. Ads that still get through are skipped.
  if (app().adblock) {
    const AD_KEYS = ["adPlacements", "adSlots", "playerAds", "adBreakHeartbeatParams"];
    const prune = (value) => {
      if (value && typeof value === "object") {
        for (const key of AD_KEYS) {
          if (key in value) delete value[key];
        }
        if (value.playerResponse) prune(value.playerResponse);
      }
      return value;
    };
    const parse = JSON.parse;
    JSON.parse = function (...args) {
      const value = parse.apply(this, args);
      return value && typeof value === "object" && AD_KEYS.some((k) => k in value) ? prune(value) : value;
    };
    const json = Response.prototype.json;
    Response.prototype.json = function (...args) {
      return json.apply(this, args).then(prune);
    };
    let initial;
    try {
      Object.defineProperty(window, "ytInitialPlayerResponse", {
        configurable: true,
        get: () => initial,
        set: (value) => {
          initial = prune(value);
        },
      });
    } catch (_) {}
  }

  // ---- exponential volume (mod) ----------------------------------------------
  // The page and the app keep thinking in linear volume; the speakers get volume^3, which
  // gives finer control at low levels (as in the old app, after PulseAudio's curve).
  if (app().exponentialVolume) {
    const EXPONENT = 3;
    const native = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, "volume");
    const wanted = new WeakMap();
    Object.defineProperty(HTMLMediaElement.prototype, "volume", {
      configurable: true,
      get() {
        const linear = native.get.call(this) ** (1 / EXPONENT);
        const stored = wanted.get(this);
        return stored !== undefined && Math.abs(stored - linear) < 0.01 ? stored : linear;
      },
      set(value) {
        wanted.set(this, value);
        native.set.call(this, value ** EXPONENT);
      },
    });
  }

  const cfg = (key, fallback) => {
    try {
      const value = window.ytcfg && window.ytcfg.get(key);
      return value === undefined || value === null ? fallback : value;
    } catch (_) {
      return fallback;
    }
  };

  const player = () => document.querySelector("#movie_player");
  const video = () => document.querySelector("video");

  async function authHeader() {
    const match = document.cookie.match(/(?:^|;\s*)(?:SAPISID|__Secure-3PAPISID)=([^;]+)/);
    if (!match) return null;
    const ts = Math.floor(Date.now() / 1000);
    const input = new TextEncoder().encode(`${ts} ${match[1]} ${location.origin}`);
    const digest = await crypto.subtle.digest("SHA-1", input);
    const hex = Array.from(new Uint8Array(digest), (b) => b.toString(16).padStart(2, "0")).join("");
    return `SAPISIDHASH ${ts}_${hex}`;
  }

  // The page's request context, in the app's language rather than the account's.
  function context() {
    const ctx = JSON.parse(JSON.stringify(cfg("INNERTUBE_CONTEXT", {})));
    const hl = app().language;
    if (hl && ctx.client) ctx.client.hl = hl;
    return ctx;
  }

  // The headers the website signs its own requests with.
  async function signedHeaders(extra) {
    const headers = Object.assign(
      {
        "X-Goog-AuthUser": String(cfg("SESSION_INDEX", 0)),
        "X-Origin": location.origin,
        "X-Youtube-Client-Name": String(cfg("INNERTUBE_CONTEXT_CLIENT_NAME", 67)),
        "X-Youtube-Client-Version": String(cfg("INNERTUBE_CLIENT_VERSION", "")),
      },
      extra,
    );
    const visitor = cfg("VISITOR_DATA", null);
    if (visitor) headers["X-Goog-Visitor-Id"] = visitor;
    const auth = await authHeader();
    if (auth) headers["Authorization"] = auth;
    return headers;
  }

  // Calls the same internal endpoints the website itself uses.
  async function api(id, endpoint, body) {
    try {
      const headers = await signedHeaders({ "Content-Type": "application/json" });

      const join = endpoint.includes("?") ? "&" : "?";
      const res = await fetch(`/youtubei/v1/${endpoint}${join}prettyPrint=false`, {
        method: "POST",
        credentials: "include",
        headers,
        body: JSON.stringify(Object.assign({ context: context() }, body)),
      });
      post({ type: "api", id, ok: res.ok, status: res.status, body: await res.text() });
    } catch (err) {
      post({ type: "api", id, ok: false, status: 0, body: String(err) });
    }
  }

  // Uploads a picture (base64 JPEG) the way the website's cover editor does: a resumable
  // upload in two steps. Answers like `api`, with the upload's JSON (its encryptedBlobId).
  async function uploadImage(id, path, base64) {
    try {
      const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
      const start = await fetch(path, {
        method: "POST",
        credentials: "include",
        headers: await signedHeaders({
          "Content-Type": "application/x-www-form-urlencoded;charset=utf-8",
          "X-Goog-Upload-Command": "start",
          "X-Goog-Upload-Protocol": "resumable",
          "X-Goog-Upload-Header-Content-Length": String(bytes.length),
        }),
        body: "",
      });
      let target = start.headers.get("X-Goog-Upload-URL");
      const uploadId = start.headers.get("X-GUploader-UploadID");
      if (!target && uploadId) target = `${path}?upload_id=${encodeURIComponent(uploadId)}&upload_protocol=resumable`;
      if (!start.ok || !target) {
        post({ type: "api", id, ok: false, status: start.status, body: (await start.text()) || "no upload address" });
        return;
      }
      const done = await fetch(target, {
        method: "POST",
        credentials: "include",
        headers: await signedHeaders({
          "Content-Type": "application/x-www-form-urlencoded;charset=utf-8",
          "X-Goog-Upload-Command": "upload, finalize",
          "X-Goog-Upload-Offset": "0",
        }),
        body: bytes,
      });
      post({ type: "api", id, ok: done.ok, status: done.status, body: await done.text() });
    } catch (err) {
      post({ type: "api", id, ok: false, status: 0, body: String(err) });
    }
  }

  // ---- playback -----------------------------------------------------------

  // Ads play in the same <video> element as the song.
  const isAd = () => {
    const p = player();
    return !!(p && p.classList && p.classList.contains("ad-showing"));
  };

  // The length of the loaded video in whole seconds, from the player's own data.
  function videoLength(videoId) {
    try {
      const details = player().getPlayerResponse().videoDetails;
      if (details && details.videoId === videoId) return Number(details.lengthSeconds) || 0;
    } catch (_) {}
    return 0;
  }

  const currentId = () => {
    try {
      return player().getVideoData().video_id || null;
    } catch (_) {
      return null;
    }
  };

  // ---- the page's own queue -------------------------------------------------
  // At the end of a song the page moves on to the next song of *its* queue, gaplessly.
  // The app owns the queue: it tells the page which song may follow (`allowedNext`, "*" for
  // any, at the end of the queue with autoplay on), and any other song is stopped at once,
  // instead of playing for a moment before the app puts its own song in.
  let requested = new URLSearchParams(location.search).get("v");
  let allowedNext = null;
  let seenId = null;
  let endedFor = null;
  let stray = null;
  function watchSong() {
    const v = video();
    const id = currentId();
    if (!v || !id || isAd() || id === seenId) return;
    const previous = seenId;
    seenId = id;
    if (!previous || id === requested || allowedNext === "*" || id === allowedNext) {
      stray = null;
      return;
    }
    stray = id;
    v.pause();
    if (requested && requested !== previous) {
      // The app already asked for another song: the page went its own way instead.
      load(requested);
    } else if (endedFor !== previous) {
      endedFor = previous;
      post({ type: "ended" });
    }
  }

  function setNext(videoId) {
    allowedNext = videoId;
  }

  let lastSent = "";
  function sendState(force) {
    watchSong();
    const p = player();
    const v = video();
    if (!v) return;
    let videoId = null;
    try {
      videoId = p && p.getVideoData ? p.getVideoData().video_id || null : null;
    } catch (_) {}
    // Signed in, the page plays the next song gaplessly in the same <video>, whose clock
    // then keeps running across songs. The player API knows the time within the song.
    const ad = isAd();
    let time = v.currentTime || 0;
    let duration = isFinite(v.duration) ? v.duration : 0;
    if (!ad && p && p.getCurrentTime && p.getDuration) {
      try {
        time = p.getCurrentTime() || 0;
        duration = p.getDuration() || 0;
      } catch (_) {}
      // A song the page loaded gaplessly reports only what it has buffered so far; the
      // video's own length is right then, and also when the listed length is not.
      const length = videoLength(videoId);
      if (length > 0 && Math.abs(duration - length) > 1.5) duration = length;
    }
    const state = {
      type: "state",
      videoId,
      time,
      duration,
      paused: v.paused,
      ended: v.ended,
      buffering: v.readyState < 3 && !v.paused,
      volume: Math.round((v.volume || 0) * 100),
      muted: v.muted,
      ad,
    };
    const key = JSON.stringify(state);
    if (force || key !== lastSent) {
      lastSent = key;
      post(state);
    }
  }

  // Ads the pruning missed: play them at 16x, muted, and press "skip" when it appears.
  let adMuted = false;
  function handleAd() {
    if (!app().adblock) return;
    const v = video();
    if (!v) return;
    if (isAd()) {
      if (v.playbackRate !== 16) v.playbackRate = 16;
      if (!v.muted) {
        v.muted = true;
        adMuted = true;
      }
      const skip = document.querySelector(".ytp-ad-skip-button-modern, .ytp-ad-skip-button, .ytp-skip-ad-button");
      if (skip) skip.click();
    } else {
      if (v.playbackRate === 16) v.playbackRate = 1;
      if (adMuted) {
        v.muted = false;
        adMuted = false;
      }
    }
  }

  // When the account starts playing elsewhere (another browser, phone), YouTube pauses this
  // page and says so in a dialog. Pass that text on, so the app can tell the user why.
  let lastNotice = "";
  function reportDialog() {
    setTimeout(() => {
      const dialogs = document.querySelectorAll("tp-yt-paper-dialog, ytmusic-message-renderer, yt-confirm-dialog-renderer");
      for (const dialog of dialogs) {
        const style = getComputedStyle(dialog);
        const box = dialog.getBoundingClientRect();
        const visible = style.display !== "none" && style.visibility !== "hidden" && box.width > 0 && box.height > 0;
        const text = (dialog.innerText || "").trim().replace(/\s+/g, " ");
        if (visible && text && text !== lastNotice && text.length < 300) {
          lastNotice = text;
          post({ type: "notice", text });
          return;
        }
      }
    }, 700);
  }

  let hooked = null;
  function hookVideo() {
    const v = video();
    if (!v || v === hooked) return;
    hooked = v;
    for (const ev of ["timeupdate", "play", "pause", "playing", "waiting", "loadedmetadata", "durationchange", "volumechange"]) {
      v.addEventListener(ev, () => {
        handleAd();
        sendState(false);
      });
    }
    for (const ev of ["loadedmetadata", "playing", "volumechange"]) {
      v.addEventListener(ev, applyVolume);
    }
    applyVolume();
    v.addEventListener("pause", reportDialog);
    // Paused by the user: the page must not start again by itself (a song that finished
    // loading, a seek, a gapless next song). Nor may a song the app did not ask for play.
    v.addEventListener("play", () => {
      if (isAd()) return;
      if (holdPaused || (stray && currentId() === stray)) v.pause();
    });
    v.addEventListener("ended", () => {
      sendState(true);
      // The end of an ad is not the end of the song.
      const id = currentId();
      if (!isAd() && endedFor !== id) {
        endedFor = id;
        post({ type: "ended" });
      }
    });
  }

  // The player announces a new song before its sound starts; the <video> events come later.
  let hookedPlayer = null;
  function hookPlayer() {
    const p = player();
    if (!p || p === hookedPlayer || typeof p.addEventListener !== "function") return;
    hookedPlayer = p;
    for (const ev of ["videodatachange", "onVideoDataChange", "onStateChange"]) {
      try {
        p.addEventListener(ev, watchSong);
      } catch (_) {}
    }
  }

  function openWatchPage(videoId, playlistId) {
    // The new page starts the song by itself; it reads this to keep it paused.
    try {
      sessionStorage.setItem("ytmHoldPaused", holdPaused ? "1" : "");
    } catch (_) {}
    post({ type: "navigating" });
    const list = playlistId ? `&list=${encodeURIComponent(playlistId)}` : "";
    location.assign(`/watch?v=${encodeURIComponent(videoId)}${list}`);
  }

  let playToken = 0;
  // The user paused: keep it paused until they press play.
  let holdPaused = false;
  try {
    holdPaused = sessionStorage.getItem("ytmHoldPaused") === "1";
    sessionStorage.removeItem("ytmHoldPaused");
  } catch (_) {}

  // Loads a song into the player and starts it, unless the user paused meanwhile.
  function load(videoId) {
    const p = player();
    requested = videoId;
    stray = null;
    endedFor = null;
    p.loadVideoById(videoId);
    setTimeout(() => {
      if (holdPaused) return;
      try {
        p.playVideo();
      } catch (_) {}
    }, 50);
  }

  function play(videoId, playlistId) {
    holdPaused = false;
    requested = videoId;
    const p = player();
    if (p && typeof p.loadVideoById === "function") {
      const token = ++playToken;
      load(videoId);
      // Signed in, the start page's player sometimes ignores the call: then open the watch page.
      setTimeout(() => {
        if (token !== playToken) return;
        let current = null;
        let state = -1;
        try {
          current = p.getVideoData().video_id;
          state = p.getPlayerState();
        } catch (_) {}
        if (current !== videoId || (state !== 1 && state !== 3 && !isAd() && !holdPaused)) {
          openWatchPage(videoId, playlistId);
        }
      }, 4000);
      return;
    }
    // No player yet (first play after start): open the watch page once.
    openWatchPage(videoId, playlistId);
  }

  function toggle() {
    const v = video();
    if (!v) return;
    setPaused(!v.paused);
  }

  function setPaused(paused) {
    holdPaused = paused;
    const v = video();
    if (!v) return;
    if (paused) v.pause();
    else v.play();
  }

  function seek(seconds) {
    const p = player();
    if (p && p.seekTo) p.seekTo(seconds, true);
    else if (video()) video().currentTime = seconds;
  }

  // YouTube restores its own saved volume whenever a song loads; the app's volume wins.
  let desiredVolume = null;
  function applyVolume() {
    const v = video();
    if (desiredVolume === null || !v) return;
    const target = Math.max(0, Math.min(1, desiredVolume / 100));
    if (Math.abs(v.volume - target) > 0.005) {
      const p = player();
      if (p && p.setVolume) p.setVolume(desiredVolume);
      v.volume = target;
    }
  }

  function setVolume(percent) {
    desiredVolume = percent;
    const p = player();
    if (p && p.setVolume) {
      p.setVolume(percent);
      if (p.unMute) p.unMute();
    }
    const v = video();
    if (v) {
      v.volume = Math.max(0, Math.min(1, percent / 100));
      v.muted = false;
    }
  }

  function debug() {
    const p = player();
    const v = video();
    let ps = null;
    try {
      ps = p && p.getPlayerState ? p.getPlayerState() : null;
    } catch (_) {}
    post({
      type: "debug",
      info: {
        url: location.href,
        visibility: document.visibilityState,
        hasPlayer: !!p,
        playerState: ps,
        adShowing: !!(p && p.classList && p.classList.contains("ad-showing")),
        videos: document.querySelectorAll("video").length,
        readyState: v ? v.readyState : null,
        networkState: v ? v.networkState : null,
        paused: v ? v.paused : null,
        time: v ? v.currentTime : null,
        error: v && v.error ? `${v.error.code} ${v.error.message}` : null,
        src: v ? String(v.src).slice(0, 80) : null,
        size: v ? `${v.clientWidth}x${v.clientHeight}` : null,
        media: performance
          .getEntriesByType("resource")
          .filter((e) => e.name.includes("googlevideo"))
          .slice(-4)
          .map((e) => `${e.responseStatus || "?"} ${Math.round(e.transferSize / 1024)}kB ${e.name.slice(8, 60)}`),
        mediaCount: performance.getEntriesByType("resource").filter((e) => e.name.includes("googlevideo")).length,
        dialog: (document.querySelector("tp-yt-paper-dialog:not([aria-hidden='true'])") || {}).innerText || null,
      },
    });
  }

  function setMuted(muted) {
    const p = player();
    if (p && p.mute && muted) p.mute();
    if (p && p.unMute && !muted) p.unMute();
    if (video()) video().muted = muted;
  }

  window.__ytm = { api, uploadImage, play, toggle, setPaused, setNext, seek, setVolume, setMuted, debug };

  // Keep the page from asking "Video paused. Continue watching?" while it is hidden.
  setInterval(() => {
    window._lact = Date.now();
  }, 60 * 1000);

  const boot = setInterval(() => {
    hookVideo();
    hookPlayer();
    if (!cfg("INNERTUBE_CONTEXT", null)) return;
    if (!window.__ytmReady) {
      window.__ytmReady = true;
      post({ type: "ready", loggedIn: !!cfg("LOGGED_IN", false), url: location.href });
    }
  }, 250);
  setTimeout(() => clearInterval(boot), 60 * 60 * 1000);
  setInterval(() => {
    hookVideo();
    hookPlayer();
  }, 2000);
})();
