//! TATA desktop app entry point.

use ely_core::{
    Assets,
    primitives::FocusScope,
    theme::ActiveTheme,
    typography::{Heading, Paragraph},
};
use gpui_kit::{
    App, AppContext, Context, FocusHandle, IntoElement, ParentElement, Render, Styled, Window,
    WindowOptions, div, px,
};

struct Shell {
    focus: FocusHandle,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = &cx.theme().colors;
        FocusScope::new(&self.focus)
            .root()
            .size_full()
            .flex()
            .bg(colors.bg)
            .child(
                div()
                    .w(px(260.))
                    .h_full()
                    .p_4()
                    .border_r_1()
                    .border_color(colors.border)
                    .child(Heading::h3("Courses")),
            )
            .child(
                div()
                    .flex_1()
                    .p_8()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(Heading::h1("TATA"))
                    .child(Paragraph::new("TATA-Assisted Teaching Assistant")),
            )
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    gpui_kit::application()
        .with_assets(Assets::before(gpui_kit::assets::Assets))
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            if let Err(err) = ely_core::init(cx) {
                tracing::error!("Ely failed to start: {err:#}");
                cx.quit();
                return;
            }
            let opened = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    Shell { focus }
                })
            });
            if let Err(err) = opened {
                tracing::error!("window failed to open: {err:#}");
                cx.quit();
            }
        });
}
