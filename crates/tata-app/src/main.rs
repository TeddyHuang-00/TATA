//! TATA desktop app entry point.

// A binary crate: `pub` marks what views share, not a public API.
#![allow(unreachable_pub)]

mod secrets;
mod state;
mod views;

use ely_core::Assets;
use gpui_kit::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("tata-worker")
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!("cannot start the background runtime: {err}");
            return;
        }
    };

    gpui_kit::application()
        .with_assets(Assets::before(gpui_kit::assets::Assets))
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            cx.set_global(state::Runtime(runtime));
            if let Err(err) = ely_core::init(cx) {
                tracing::error!("Ely failed to start: {err:#}");
                cx.quit();
                return;
            }
            let state = state::init(cx);
            // `tata-gui <course id>/<assignment id>` opens that assignment.
            if let Some((course, assignment)) = std::env::args()
                .nth(1)
                .as_deref()
                .and_then(|arg| arg.split_once('/'))
                .and_then(|(c, a)| Some((c.parse().ok()?, a.parse().ok()?)))
            {
                state.update(cx, |s, cx| s.select(course, assignment, cx));
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                app_id: Some("tata".to_owned()),
                ..WindowOptions::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let shell = views::shell::Shell::new(state, cx);
                    window.focus(shell.focus_handle(), cx);
                    shell
                })
            });
            if let Err(err) = opened {
                tracing::error!("window failed to open: {err:#}");
                cx.quit();
            }
        });
}
