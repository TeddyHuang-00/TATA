//! TATA desktop app entry point.

// A binary crate: `pub` marks what views share, not a public API.
#![allow(unreachable_pub)]
// Declarative view builders read top to bottom; splitting them hurts more than length.
#![allow(clippy::too_many_lines)]
// Nested `match`es over optional state read better in view code than
// `map_or` closures.
#![allow(clippy::option_if_let_else)]

mod keys;
mod state;
mod views;

use ely_core::Assets;
use gpui_kit::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};
use state::AppState;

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
            ely_documents::bind_keys(cx);
            keys::bind(cx);
            let state = state::init(cx);
            match std::env::args().nth(1).as_deref() {
                Some("setup") => state.update(cx, |s, cx| s.open_setup(true, cx)),
                // `tata-gui settings[/<section>]`, e.g. `settings/about`.
                Some(arg) if arg == "settings" || arg.starts_with("settings/") => {
                    let wanted = arg
                        .strip_prefix("settings/")
                        .and_then(|rest| rest.split('/').next())
                        .unwrap_or("appearance");
                    let section = state::SettingsSection::ALL
                        .into_iter()
                        .find(|s| s.label().to_lowercase().starts_with(&wanted.to_lowercase()))
                        .unwrap_or(state::SettingsSection::Appearance);
                    state.update(cx, |s, cx| s.open_settings(section, cx));
                }
                Some(arg) if arg == "library" || arg.starts_with("library/") => {
                    state.update(cx, AppState::open_library);
                }
                _ => {}
            }
            // `tata-gui <course>/<assignment>[/<student>]` opens that page.
            let target: Vec<u64> = std::env::args().nth(1).map_or_else(Vec::new, |arg| {
                arg.split('/').filter_map(|p| p.parse().ok()).collect()
            });
            if let [course] = target[..] {
                state.update(cx, |s, cx| s.open_course(course, cx));
            }
            if let [course, assignment, ref rest @ ..] = target[..] {
                state.update(cx, |s, cx| {
                    s.select(course, assignment, cx);
                    // `…/publish` opens the publish tab (a dry run);
                    // `…/similarity[/<a>/<b>]` the similarity tab.
                    let arg = std::env::args().nth(1).unwrap_or_default();
                    if arg.ends_with("/publish") {
                        s.set_tab(state::AssignmentTab::Publish, cx);
                    } else if arg.contains("/similarity") {
                        s.set_tab(state::AssignmentTab::Similarity, cx);
                        if let [a, b] = rest[..] {
                            s.compare(Some((a, b)), cx);
                        }
                    } else {
                        s.review(rest.first().copied(), cx);
                    }
                });
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                app_id: Some("tata".to_owned()),
                // Narrower than this, even the one-column layout gets cramped.
                window_min_size: Some(size(px(640.), px(480.))),
                ..WindowOptions::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                // Follow a system theme change while running.
                window
                    .observe_window_appearance(|window, _| window.refresh())
                    .detach();
                cx.new(|cx| {
                    let shell = views::shell::Shell::new(state, window, cx);
                    window.focus(shell.focus_handle(), cx);
                    shell
                })
            });
            cx.spawn(async move |cx| {
                if let Err(err) = opened.await {
                    tracing::error!("window failed to open: {err:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
