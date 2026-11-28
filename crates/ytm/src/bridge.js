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
    const report = () => post({ type: "page", host: location.hostname, url: location.href });
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", report);
    } else {
      report();
    }
    return;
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

  // Calls the same internal endpoints the website itself uses.
  async function api(id, endpoint, body) {
    try {
      const headers = {
        "Content-Type": "application/json",
        "X-Goog-AuthUser": String(cfg("SESSION_INDEX", 0)),
        "X-Origin": location.origin,
        "X-Youtube-Client-Name": String(cfg("INNERTUBE_CONTEXT_CLIENT_NAME", 67)),
        "X-Youtube-Client-Version": String(cfg("INNERTUBE_CLIENT_VERSION", "")),
      };
      const visitor = cfg("VISITOR_DATA", null);
      if (visitor) headers["X-Goog-Visitor-Id"] = visitor;
      const auth = await authHeader();
      if (auth) headers["Authorization"] = auth;

      const join = endpoint.includes("?") ? "&" : "?";
      const res = await fetch(`/youtubei/v1/${endpoint}${join}prettyPrint=false`, {
        method: "POST",
        credentials: "include",
        headers,
        body: JSON.stringify(Object.assign({ context: cfg("INNERTUBE_CONTEXT", {}) }, body)),
      });
      post({ type: "api", id, ok: res.ok, status: res.status, body: await res.text() });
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

  let lastSent = "";
  function sendState(force) {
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

  let hooked = null;
  function hookVideo() {
    const v = video();
    if (!v || v === hooked) return;
    hooked = v;
    for (const ev of ["timeupdate", "play", "pause", "playing", "waiting", "loadedmetadata", "durationchange", "volumechange"]) {
      v.addEventListener(ev, () => sendState(false));
    }
    for (const ev of ["loadedmetadata", "playing", "volumechange"]) {
      v.addEventListener(ev, applyVolume);
    }
    applyVolume();
    v.addEventListener("ended", () => {
      sendState(true);
      // The end of an ad is not the end of the song.
      if (!isAd()) post({ type: "ended" });
    });
  }

  function play(videoId, playlistId) {
    const p = player();
    if (p && typeof p.loadVideoById === "function") {
      p.loadVideoById(videoId);
      setTimeout(() => {
        try {
          p.playVideo();
        } catch (_) {}
      }, 50);
      return;
    }
    // No player yet (first play after start): open the watch page once.
    post({ type: "navigating" });
    const list = playlistId ? `&list=${encodeURIComponent(playlistId)}` : "";
    location.assign(`/watch?v=${encodeURIComponent(videoId)}${list}`);
  }

  function toggle() {
    const v = video();
    if (!v) return;
    if (v.paused) v.play();
    else v.pause();
  }

  function setPaused(paused) {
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

  window.__ytm = { api, play, toggle, setPaused, seek, setVolume, setMuted, debug };

  // Keep the page from asking "Video paused. Continue watching?" while it is hidden.
  setInterval(() => {
    window._lact = Date.now();
  }, 60 * 1000);

  const boot = setInterval(() => {
    hookVideo();
    if (!cfg("INNERTUBE_CONTEXT", null)) return;
    if (!window.__ytmReady) {
      window.__ytmReady = true;
      post({ type: "ready", loggedIn: !!cfg("LOGGED_IN", false), url: location.href });
    }
  }, 250);
  setTimeout(() => clearInterval(boot), 60 * 60 * 1000);
  setInterval(hookVideo, 2000);
})();
