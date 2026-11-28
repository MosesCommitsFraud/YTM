// Release builds start without a console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app;
mod assets;
mod bridge;
mod instance;
mod palette;

use std::sync::Arc;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("ytm=info,warn")).init();

    let Some(_instance) = instance::acquire() else {
        log::info!("YTM is already running");
        return;
    };
    instance::wait_for_profile(&instance::profile_dir(), std::time::Duration::from_secs(15));

    // The WebView only renders inside a GPUI window without direct composition.
    #[cfg(target_os = "windows")]
    unsafe {
        std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "true");
    }

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .with_http_client(Arc::new(reqwest_client::ReqwestClient::new()))
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            let bounds = Bounds::centered(None, size(px(1320.), px(840.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(960.), px(600.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("YTM".into()),
                    ..Default::default()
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
