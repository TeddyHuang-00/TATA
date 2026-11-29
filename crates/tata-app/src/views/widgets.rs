//! Small pieces shared by several views.

use ely_core::{
    data_display::Tone,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
};
use gpui_kit::{App, Div, FontWeight, IntoElement, ParentElement, Styled, div};

/// A badge that leads with an icon (Ely's `Badge` has none).
pub fn tag(icon: IconName, label: impl Into<gpui_kit::SharedString>, tone: Tone, cx: &App) -> Div {
    let theme = cx.theme();
    let c = &theme.colors;
    let (fill, text) = match tone {
        Tone::Neutral => (c.hover, c.fg_muted),
        Tone::Accent => (c.accent, c.on_accent),
        Tone::Info => (c.info_subtle, c.info),
        Tone::Success => (c.success_subtle, c.success),
        Tone::Warning => (c.warning_subtle, c.warning),
        Tone::Danger => (c.danger_subtle, c.danger),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px_1p5()
        .h(theme.control_height(ControlSize::Sm) * 0.75)
        .rounded(theme.radius(Radius::Sm))
        .bg(fill)
        .text_size(theme.text_size(TextSize::Xs))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text)
        .child(Icon::new(icon).size(IconSize::Xs).color(text))
        .child(label.into())
}

/// A small heading with an icon, for sections inside a card.
pub fn label(
    icon: IconName,
    text: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(theme.text_size(TextSize::Xs))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.colors.fg_subtle)
        .child(Icon::new(icon).size(IconSize::Sm))
        .child(text.into())
}
