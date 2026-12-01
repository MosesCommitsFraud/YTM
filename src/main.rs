// Release builds start without a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod assets;
mod audio_session;
mod backdrop;
mod bridge;
mod discord;
mod i18n;
mod download;
mod instance;
mod loader;
mod lyrics;
mod media;
mod palette;
mod settings;
mod system;
mod smooth_scroll;
mod taskbar;
mod updater;

use std::sync::Arc;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

/// Drops one known, harmless message: while WebView2 is created, Windows delivers window
/// messages that GPUI cannot handle yet and logs as "already borrowed" errors (about a
/// hundred lines on every start). Everything else goes to env_logger.
struct QuietLogger(env_logger::Logger);

impl log::Log for QuietLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        if self.0.matches(record) && !record.args().to_string().contains("RefCell already borrowed") {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

fn init_logging() {
    let logger = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("ytm=info,warn")).build();
    log::set_max_level(logger.filter());
    let _ = log::set_boxed_logger(Box::new(QuietLogger(logger)));
}

/// The saved window place, if it is still on a connected display; otherwise centered.
fn initial_bounds(cx: &App) -> WindowBounds {
    let centered = WindowBounds::Windowed(Bounds::centered(None, size(px(1320.), px(840.)), cx));
    let Some(saved) = settings::Settings::load().window else { return centered };
    let bounds = Bounds::new(point(px(saved.x), px(saved.y)), size(px(saved.width.max(960.)), px(saved.height.max(600.))));
    // At least the top strip (where the title bar is) must be on some display.
    let grip = Bounds::new(bounds.origin, size(bounds.size.width, px(40.)));
    let visible = cx.displays().iter().any(|display| {
        let overlap = display.bounds().intersect(&grip);
        overlap.size.width > px(100.) && overlap.size.height > px(20.)
    });
    match (visible, saved.maximized) {
        (false, _) => centered,
        (true, true) => WindowBounds::Maximized(bounds),
        (true, false) => WindowBounds::Windowed(bounds),
    }
}

fn main() {
    init_logging();

    let after_update = std::env::args().any(|arg| arg == instance::AFTER_UPDATE_ARG);
    let Some(_instance) = instance::acquire(after_update) else {
        log::info!("YTM is already running");
        return;
    };
    instance::wait_for_profile(&instance::profile_dir(), std::time::Duration::from_secs(15));

    // The WebView only renders inside a GPUI window without direct composition.
    #[cfg(target_os = "windows")]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true");
    }

    // Before any window: notifications and the media overlay show the app as "YTM".
    system::register_app_id();
    // Other apps list the music as "msedgewebview2.exe" unless its sound is named.
    audio_session::start();

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        // GitHub's API refuses requests without a user agent.
        .with_http_client(Arc::new(
            reqwest_client::ReqwestClient::user_agent(concat!("YTM/", env!("CARGO_PKG_VERSION")))
                .unwrap_or_else(|_| reqwest_client::ReqwestClient::new()),
        ))
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let options = WindowOptions {
                window_bounds: Some(initial_bounds(cx)),
                window_min_size: Some(size(px(960.), px(600.))),
                // The app draws its own title bar (see `render_title_bar`).
                titlebar: Some(TitlebarOptions {
                    title: Some("YTM".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(16.))),
                }),
                ..Default::default()
            };
            let (window, _) =
                gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::YtmApp::new(window, cx)))
                    .expect("failed to open the main window");
            // Creating the WebView2 runs a nested Windows message loop while the window is
            // being built. Frames requested during it fail, and GPUI only schedules a new
            // frame when the window *becomes* dirty, so it would stay black. Ask again now.
            window
                .update(cx, |_, window, _| window.on_next_frame(|_, _| {}))
                .ok();
            cx.activate(true);
        });
}
