mod client;
mod config;
mod control;
mod desktop;
mod gateway;
mod gpu;
mod ports;
mod service;
mod state;
mod supervisor;
mod ui;
mod version;

use std::time::Duration;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::{client::Backend, config::AppConfig, state::Shared, ui::AppView};

actions!(meow_provider, [Quit]);

fn main() {
    match std::env::args().nth(1).as_deref() {
        // The background service: gateway + engines, no window.
        Some("daemon") => std::process::exit(service::run_daemon()),
        Some("--register-desktop") => {
            println!("{:?}", desktop::register_current());
            return;
        }
        _ => {}
    }
    // Point the app-menu entry at this build if it is the newest one; never blocks startup.
    std::thread::spawn(desktop::register_current);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("meow-ui-rt")
        .enable_all()
        .build()
        .expect("tokio runtime");

    // The window shows a mirror of the service's state; seed it from disk until the first sync.
    // Only the service writes the config file.
    let mirror = Shared::new(AppConfig::read_file().unwrap_or_default());
    let backend = Backend::spawn(mirror.clone(), runtime.handle());
    backend.start_service();
    backend.wait_synced(Duration::from_secs(4));

    let app = gpui_kit::application().with_assets(ui::widgets::AppAssets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        ui::theme::load_fonts(cx);
        let theme_choice = mirror.config.read().theme;
        ui::theme::apply(theme_choice, None, cx);

        cx.bind_keys([KeyBinding::new("ctrl-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Closing the window only closes the UI; the service keeps serving.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1320.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(980.), px(640.))),
            app_id: Some("meow-provider".into()),
            window_decorations: Some(WindowDecorations::Client),
            titlebar: Some(TitlebarOptions {
                title: Some("MeowProvider".into()),
                ..TitleBar::title_bar_options()
            }),
            ..TitleBar::window_options()
        };
        let (mirror, backend) = (mirror.clone(), backend.clone());
        gpui_kit::open_window(options, cx, move |window, cx| {
            ui::theme::apply(theme_choice, Some(window), cx);
            cx.new(|cx| AppView::new(mirror, backend, window, cx))
        })
        .expect("open window");
        cx.activate(true);
    });
    drop(runtime);
}
