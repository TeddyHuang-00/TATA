//! A rubric as one card per criterion: name, points, what earns credit,
//! the rating scale, and how levels turn into points.

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton},
    forms::{Choice, Input, InputEvent, Select, TextInput},
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_core::rubric::{Criterion, Grading, RatingScale, Rubric, fmt_pts};

const SCALES: [RatingScale; 3] = [
    RatingScale::Binary,
    RatingScale::Ternary,
    RatingScale::Likert,
];
const GRADINGS: [Grading; 5] = [
    Grading::Standard,
    Grading::Strict,
    Grading::RoundUp,
    Grading::HalfUp,
    Grading::Custom,
];

const fn scale_help(scale: RatingScale) -> &'static str {
    match scale {
        RatingScale::Binary => "correct / incorrect",
        RatingScale::Ternary => "correct / partial / incorrect",
        RatingScale::Likert => "five levels",
    }
}

const fn grading_help(grading: Grading) -> &'static str {
    match grading {
        Grading::Standard => "levels earn an even share of the points",
        Grading::Strict => "only the top level earns points",
        Grading::RoundUp => "even shares, rounded up to whole points",
        Grading::HalfUp => "even shares, rounded up to half points",
        Grading::Custom => "points per level, lowest first",
    }
}

/// One criterion being edited.
struct Card {
    /// Stable across reordering, for element ids.
    key: u64,
    name: Entity<TextInput>,
    desc: Entity<TextInput>,
    pts: Entity<TextInput>,
    rating: RatingScale,
    grading: Grading,
    /// Points per level for custom grading, comma separated.
    scale: Entity<TextInput>,
}

pub struct RubricEditor {
    cards: Vec<Card>,
    next_key: u64,
}

impl RubricEditor {
    pub fn new(rubric: &Rubric, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut editor = Self {
            cards: Vec::new(),
            next_key: 0,
        };
        for criterion in &rubric.criteria {
            let card = editor.card(criterion, window, cx);
            editor.cards.push(card);
        }
        editor
    }

    fn input(
        text: &str,
        build: impl FnOnce(TextInput) -> TextInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| {
            let mut input = build(TextInput::new(window, cx));
            input.set_text(text.to_owned(), cx);
            input
        });
        cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Changed {
                cx.notify();
            }
        })
        .detach();
        input
    }

    fn card(&mut self, c: &Criterion, window: &mut Window, cx: &mut Context<Self>) -> Card {
        self.next_key += 1;
        let scale = c.custom_scale.as_ref().map_or_else(String::new, |s| {
            s.iter().map(|p| fmt_pts(*p)).collect::<Vec<_>>().join(", ")
        });
        Card {
            key: self.next_key,
            name: Self::input(&c.name, |i| i.placeholder("Criterion name"), window, cx),
            desc: Self::input(
                &c.desc,
                |i| {
                    i.multi_line(3, 12)
                        .placeholder("What a correct answer does, and what a partial one misses.")
                },
                window,
                cx,
            ),
            pts: Self::input(
                &fmt_pts(c.pts),
                |i| i.filter(|ch| ch.is_ascii_digit() || ch == '.'),
                window,
                cx,
            ),
            rating: c.rating,
            grading: c.grading,
            scale: Self::input(
                &scale,
                |i| {
                    i.placeholder("e.g. 0, 2, 5")
                        .filter(|ch| ch.is_ascii_digit() || ".,; ".contains(ch))
                },
                window,
                cx,
            ),
        }
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let blank = Criterion {
            name: String::new(),
            desc: String::new(),
            pts: 10.0,
            rating: RatingScale::Ternary,
            grading: Grading::Standard,
            custom_scale: None,
        };
        let card = self.card(&blank, window, cx);
        self.cards.push(card);
        cx.notify();
    }

    fn remove(&mut self, key: u64, cx: &mut Context<Self>) {
        self.cards.retain(|c| c.key != key);
        cx.notify();
    }

    fn shift(&mut self, key: u64, up: bool, cx: &mut Context<Self>) {
        let Some(i) = self.cards.iter().position(|c| c.key == key) else {
            return;
        };
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        if let Some(j) = j.filter(|j| *j < self.cards.len()) {
            self.cards.swap(i, j);
            cx.notify();
        }
    }

    fn card_mut(&mut self, key: u64) -> Option<&mut Card> {
        self.cards.iter_mut().find(|c| c.key == key)
    }

    /// The rubric as edited. Points that do not parse become 0, which
    /// validation then reports.
    pub fn rubric(&self, cx: &gpui_kit::App) -> Rubric {
        let number = |text: &str| text.trim().parse::<f64>().unwrap_or(0.0);
        Rubric {
            criteria: self
                .cards
                .iter()
                .map(|c| {
                    let scale: Vec<f64> = c
                        .scale
                        .read(cx)
                        .text()
                        .split([',', ';', ' '])
                        .filter(|p| !p.trim().is_empty())
                        .map(number)
                        .collect();
                    Criterion {
                        name: c.name.read(cx).text().trim().to_owned(),
                        desc: c.desc.read(cx).text().trim().to_owned(),
                        pts: number(c.pts.read(cx).text()),
                        rating: c.rating,
                        grading: c.grading,
                        custom_scale: (c.grading == Grading::Custom).then_some(scale),
                    }
                })
                .collect(),
        }
    }
}

impl Render for RubricEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let total: f64 = self
            .cards
            .iter()
            .map(|c| c.pts.read(cx).text().trim().parse::<f64>().unwrap_or(0.0))
            .sum();
        let count = self.cards.len();
        let mut column = div().flex().flex_col().gap_3();
        for (index, card) in self.cards.iter().enumerate() {
            let key = card.key;
            let id = |what: &str| SharedString::from(format!("{what}-{key}"));
            let rating = Select::new(
                id("rating"),
                SCALES.map(|s| Choice::new(s.to_string(), s.to_string()).note(scale_help(s))),
            )
            .label("Rating scale")
            .size(ControlSize::Sm)
            .selected(card.rating.to_string())
            .on_change(cx.listener(move |editor, value: &SharedString, _, cx| {
                let picked = SCALES.into_iter().find(|s| s.to_string() == value.as_ref());
                if let (Some(card), Some(scale)) = (editor.card_mut(key), picked) {
                    card.rating = scale;
                    cx.notify();
                }
            }));
            let grading = Select::new(
                id("grading"),
                GRADINGS.map(|g| Choice::new(g.to_string(), g.to_string()).note(grading_help(g))),
            )
            .label("Grading")
            .size(ControlSize::Sm)
            .selected(card.grading.to_string())
            .on_change(cx.listener(move |editor, value: &SharedString, _, cx| {
                let picked = GRADINGS
                    .into_iter()
                    .find(|g| g.to_string() == value.as_ref());
                if let (Some(card), Some(grading)) = (editor.card_mut(key), picked) {
                    card.grading = grading;
                    cx.notify();
                }
            }));
            let field = |label: &'static str| {
                div()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(theme.colors.fg_muted)
                    .child(label)
            };
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded(theme.radius(Radius::Lg))
                    .border_1()
                    .border_color(theme.colors.border)
                    .bg(theme.colors.surface)
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(theme.text_size(TextSize::Sm))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.colors.fg_muted)
                                    .pb_1()
                                    .child(format!("{}", index + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(160.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field("Name"))
                                    .child(Input::new(&card.name)),
                            )
                            .child(
                                div()
                                    .w(px(88.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field("Points"))
                                    .child(Input::new(&card.pts)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .pb_1()
                                    .child(
                                        IconButton::new(id("up"), IconName::ArrowUp)
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Sm)
                                            .tooltip("Move up")
                                            .disabled(index == 0)
                                            .on_click(cx.listener(move |e, _, _, cx| {
                                                e.shift(key, true, cx);
                                            })),
                                    )
                                    .child(
                                        IconButton::new(id("down"), IconName::ArrowDown)
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Sm)
                                            .tooltip("Move down")
                                            .disabled(index + 1 == count)
                                            .on_click(cx.listener(move |e, _, _, cx| {
                                                e.shift(key, false, cx);
                                            })),
                                    )
                                    .child(
                                        IconButton::new(id("delete"), IconName::Trash2)
                                            .variant(ButtonVariant::Ghost)
                                            .size(ControlSize::Sm)
                                            .tooltip("Delete criterion")
                                            .on_click(cx.listener(move |e, _, _, cx| {
                                                e.remove(key, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field("What earns credit"))
                            .child(Input::new(&card.desc)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(240.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field("Rating scale"))
                                    .child(rating),
                            )
                            .child(
                                div()
                                    .w(px(240.))
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(field("Grading"))
                                    .child(grading),
                            )
                            .when(card.grading == Grading::Custom, |row| {
                                row.child(
                                    div()
                                        .w(px(200.))
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(field("Points per level"))
                                        .child(Input::new(&card.scale)),
                                )
                            }),
                    ),
            );
        }
        column.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    Button::new("add-criterion", "Add criterion")
                        .icon(IconName::Plus)
                        .variant(ButtonVariant::Secondary)
                        .size(ControlSize::Sm)
                        .on_click(cx.listener(|editor, _, window, cx| editor.add(window, cx))),
                )
                .child(Caption::new(format!(
                    "{count} criteria · {} points in total",
                    fmt_pts(total)
                ))),
        )
    }
}
