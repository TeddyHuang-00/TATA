//! Small pieces shared by several views.

use ely_core::{
    data_display::Tone,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
};
use gpui_kit::{
    AnyElement, App, Div, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, div,
};

/// A page: header with title, note and actions, then the body.
///
/// Ely's `Page` lets a long title push the actions off screen; here the title
/// gives way (truncated) and the actions keep their width.
#[derive(IntoElement)]
pub struct Page {
    title: SharedString,
    subtitle: Option<SharedString>,
    actions: Vec<AnyElement>,
    body: Vec<AnyElement>,
}

impl Page {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            actions: Vec::new(),
            body: Vec::new(),
        }
    }

    /// A note under the title.
    pub fn subtitle(mut self, text: impl Into<SharedString>) -> Self {
        self.subtitle = Some(text.into());
        self
    }

    /// Adds an action at the header's end.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl ParentElement for Page {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl RenderOnce for Page {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let title = div()
            .w_full()
            .whitespace_normal()
            .text_size(theme.text_size(TextSize::Xxl))
            .font_weight(FontWeight::SEMIBOLD)
            .child(self.title);
        // The subtitle shares its row with the actions, so a long course name
        // wraps instead of squeezing them out; the title keeps a row of its
        // own.
        let mut row = div().flex().items_center().gap_6().child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_size(theme.text_size(TextSize::Md))
                .text_color(theme.colors.fg_muted)
                .children(self.subtitle),
        );
        row = row.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .children(self.actions),
        );
        div()
            .flex()
            .flex_col()
            .gap_8()
            .px_10()
            .py_8()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pb_6()
                    .border_b_1()
                    .border_color(theme.colors.border)
                    .child(title)
                    .child(row),
            )
            .child(div().flex().flex_col().gap_6().children(self.body))
    }
}

/// Fill and text colors of a tone.
pub fn tone_colors(tone: Tone, cx: &App) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
    let c = &cx.theme().colors;
    match tone {
        Tone::Neutral => (c.hover, c.fg_muted),
        Tone::Accent => (c.accent, c.on_accent),
        Tone::Info => (c.info_subtle, c.info),
        Tone::Success => (c.success_subtle, c.success),
        Tone::Warning => (c.warning_subtle, c.warning),
        Tone::Danger => (c.danger_subtle, c.danger),
    }
}

/// The tone of a rating level by its place on the scale (`index` 0 is the
/// best of `count`): green, amber in between, red.
pub const fn level_tone(index: usize, count: usize) -> Tone {
    if index == 0 {
        Tone::Success
    } else if index + 1 >= count {
        Tone::Danger
    } else {
        Tone::Warning
    }
}

/// A rating to pick: tinted by its tone, filled when chosen.
pub fn rating_chip(
    id: gpui_kit::SharedString,
    text: impl Into<gpui_kit::SharedString>,
    tone: Tone,
    chosen: bool,
    icon: Option<IconName>,
    cx: &App,
) -> gpui_kit::Stateful<Div> {
    use gpui_kit::{InteractiveElement, prelude::FluentBuilder};
    let theme = cx.theme();
    let (fill, color) = tone_colors(tone, cx);
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap_1p5()
        .h(theme.control_height(ControlSize::Sm))
        .px_3()
        .rounded(theme.radius(Radius::Md))
        .border_1()
        .cursor_pointer()
        .text_size(theme.text_size(TextSize::Sm))
        .map(|d| {
            if chosen {
                d.bg(fill)
                    .border_color(color)
                    .text_color(color)
                    .font_weight(FontWeight::SEMIBOLD)
            } else {
                d.border_color(theme.colors.border)
                    .text_color(theme.colors.fg_muted)
                    .hover(move |s| s.bg(fill).text_color(color))
            }
        })
        .when_some(icon, |d, icon| d.child(Icon::new(icon).size(IconSize::Sm)))
        .child(text.into())
}

/// A badge that leads with an icon (Ely's `Badge` has none).
pub fn tag(icon: IconName, label: impl Into<gpui_kit::SharedString>, tone: Tone, cx: &App) -> Div {
    let theme = cx.theme();
    let (fill, text) = tone_colors(tone, cx);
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

/// A long message (an error with a list of problems) as a title, bullets,
/// and a closing hint: "head: a; b; c. Hint" reads far better split up.
pub fn message_block(text: &str, icon: IconName, color: gpui_kit::Hsla, cx: &App) -> Div {
    let theme = cx.theme();
    let (head, items, hint) = split_message(text);
    let mut block = div().flex().flex_col().gap_2().child(
        div()
            .flex()
            .items_start()
            .gap_2()
            .child(Icon::new(icon).size(IconSize::Sm).color(color))
            .child(div().flex_1().min_w_0().child(capitalized(head))),
    );
    if !items.is_empty() {
        let mut list = div().flex().flex_col().gap_1().pl_6();
        for item in items {
            list = list.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(Icon::new(IconName::Dot).size(IconSize::Sm))
                    .child(div().flex_1().min_w_0().child(capitalized(item))),
            );
        }
        block = block.child(list);
    }
    if let Some(hint) = hint {
        block = block.child(
            div()
                .flex()
                .items_start()
                .gap_2()
                .text_color(theme.colors.fg_muted)
                .child(Icon::new(IconName::Lightbulb).size(IconSize::Sm))
                .child(div().flex_1().min_w_0().child(capitalized(hint))),
        );
    }
    block
}

fn capitalized(text: &str) -> String {
    let mut chars = text.trim().chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// "head: a; b; c. Hint" → (head, [a, b, c], Some(hint)). Text without a
/// `; ` list stays whole.
fn split_message(text: &str) -> (&str, Vec<&str>, Option<&str>) {
    let Some((head, rest)) = text.split_once(": ").filter(|(_, r)| r.contains("; ")) else {
        return (text, Vec::new(), None);
    };
    let (items, hint) = match rest.rsplit_once(". ") {
        Some((items, hint)) => (items, Some(hint.trim_end_matches('.'))),
        None => (rest, None),
    };
    (head, items.split("; ").collect(), hint)
}

#[cfg(test)]
mod tests {
    use super::split_message;

    #[test]
    fn messages_split_into_head_items_and_hint() {
        let text = "the rubric on Canvas does not match: no criterion named 'A'; 'B' is 4 pts \
                    on Canvas but 2 pts here. Align the rubric on Canvas";
        let (head, items, hint) = split_message(text);
        assert_eq!(head, "the rubric on Canvas does not match");
        assert_eq!(
            items,
            [
                "no criterion named 'A'",
                "'B' is 4 pts on Canvas but 2 pts here"
            ]
        );
        assert_eq!(hint, Some("Align the rubric on Canvas"));
        assert_eq!(
            split_message("timeout: try again"),
            ("timeout: try again", vec![], None)
        );
    }
}
