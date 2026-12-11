//! The similarity tab: ranked pairs of overlapping submissions, and a
//! side-by-side view with the shared passages highlighted.

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    feedback::EmptyState,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, Context, Entity, FontWeight, HighlightStyle, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, StyledText, Window,
    div, prelude::FluentBuilder,
};
use tata_service::{AssignmentKey, CompareSide, PairComparison, SimilarityReport};

use crate::{
    state::AppState,
    views::{
        layout::Width,
        widgets::{Pressable, label, tag},
    },
};

/// Pairs below this are not worth a TA's time.
const LIST_FLOOR: f64 = 25.0;

pub struct SimilarityView {
    state: Entity<AppState>,
    /// What was loaded, and for which state.
    loaded: Option<(LoadKey, Loaded)>,
}

/// (assignment, pair being compared, state revision).
type LoadKey = (u64, Option<(u64, u64)>, u64);

enum Loaded {
    Report(SimilarityReport),
    Pair(Box<PairComparison>),
    Error(String),
}

impl SimilarityView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            loaded: None,
        }
    }

    fn ensure_loaded(&mut self, cx: &App) {
        let s = self.state.read(cx);
        let (Some(service), Some((course_id, assignment_id))) = (&s.service, s.selected) else {
            self.loaded = None;
            return;
        };
        let key = (assignment_id, s.comparing, s.revision);
        if self.loaded.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let target = AssignmentKey {
            course_id,
            assignment_id,
        };
        let loaded = match s.comparing {
            Some((a, b)) => service
                .compare_pair(target, a, b)
                .map(|c| Loaded::Pair(Box::new(c))),
            None => service
                .similarity(target, Some(LIST_FLOOR))
                .map(Loaded::Report),
        }
        .unwrap_or_else(|e| Loaded::Error(e.to_string()));
        self.loaded = Some((key, loaded));
    }
}

impl Render for SimilarityView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_loaded(cx);
        let stacked = Width::of(window) == Width::Compact;
        match self.loaded.as_ref().map(|(_, l)| l) {
            Some(Loaded::Report(report)) => report_view(&self.state, report, cx).into_any_element(),
            Some(Loaded::Pair(pair)) => {
                pair_view(&self.state, pair, stacked, cx).into_any_element()
            }
            Some(Loaded::Error(e)) => Caption::new(e.clone()).into_any_element(),
            None => div().into_any_element(),
        }
    }
}

fn report_view(state: &Entity<AppState>, report: &SimilarityReport, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let check = {
        let state = state.clone();
        let checking = {
            let s = state.read(cx);
            s.selected
                .is_some_and(|(_, a)| s.similarity_checking.contains(&a))
        };
        Button::new(
            "check-similarity",
            if checking {
                "Checking…"
            } else if report.computed_at.is_some() {
                "Check again"
            } else {
                "Check similarity"
            },
        )
        .icon(IconName::Search)
        .variant(if report.computed_at.is_some() {
            ButtonVariant::Secondary
        } else {
            ButtonVariant::Primary
        })
        .loading(checking)
        .disabled(checking)
        .on_click(move |_, _, cx| state.update(cx, AppState::check_similarity))
    };
    let threshold = report_threshold(state, cx);
    let flagged = report.pairs.iter().filter(|p| p.score >= threshold).count();
    let mut column = div().flex().flex_col().gap_4().child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(check)
            .child(div().flex_1().min_w(gpui_kit::px(240.)).child(Caption::new(match report.computed_at {
                None => "Compares every pair of converted submissions for shared code and prose. \
                         The assignment's instructions and starter code never count."
                    .to_owned(),
                Some(_) => format!(
                    "{flagged} pair(s) at or above {threshold:.0} %, {} more above {LIST_FLOOR:.0} %.",
                    report.pairs.len() - flagged
                ),
            }))),
    );
    column = column.child(template_card(state, report, cx));
    if report.computed_at.is_some() && report.pairs.is_empty() {
        column = column.child(
            EmptyState::new("no-pairs", IconName::CircleCheck, "No notable overlap")
                .body("No two submissions share more than a quarter of their content."),
        );
    }
    let mut list = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border);
    for pair in &report.pairs {
        let (a, b) = (pair.student_a, pair.student_b);
        let open = state.clone();
        let tone = if pair.score >= threshold {
            Tone::Danger
        } else if pair.score >= 50.0 {
            Tone::Warning
        } else {
            Tone::Neutral
        };
        // Each channel's share of either side; empty channels are left out.
        let mut channels = div().flex().flex_wrap().justify_end().gap_1();
        for (icon, name, v) in [
            (IconName::Code, "code", pair.code),
            (IconName::Type, "prose", pair.text),
        ] {
            if let Some((x, y)) = v.filter(|(x, y)| *x >= 0.5 || *y >= 0.5) {
                channels = channels.child(tag(
                    icon,
                    format!("{name} {x:.0} / {y:.0} %"),
                    Tone::Neutral,
                    cx,
                ));
            }
        }
        list = list.child(
            div()
                .id(SharedString::from(format!("pair-{a}-{b}")))
                .pressable(
                    gpui_kit::Role::Button,
                    format!(
                        "Compare {} and {}, {:.0} % similar",
                        pair.name_a, pair.name_b, pair.score
                    ),
                    cx,
                )
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(theme.colors.border)
                .cursor_pointer()
                .hover(|style| style.bg(theme.colors.hover))
                .on_click(move |_, _, cx| open.update(cx, |s, cx| s.compare(Some((a, b)), cx)))
                .child(Badge::new(format!("{:.0} %", pair.score)).tone(tone))
                .child(
                    div()
                        .flex_1()
                        .min_w(gpui_kit::px(200.))
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(format!("{}  ↔  {}", pair.name_a, pair.name_b)),
                )
                .child(channels),
        );
    }
    if !report.pairs.is_empty() {
        column = column.child(list);
    }
    column
}

/// The starter template: what it is, and choose / replace / remove.
fn template_card(
    state: &Entity<AppState>,
    report: &SimilarityReport,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let choose = {
        let state = state.clone();
        Button::new(
            "template-choose",
            if report.template.is_some() {
                "Replace…"
            } else {
                "Choose file…"
            },
        )
        .icon(IconName::FolderOpen)
        .size(ControlSize::Sm)
        .variant(ButtonVariant::Secondary)
        .on_click(move |_, _, cx| state.update(cx, |_, cx| AppState::pick_template(cx)))
    };
    let remove = report.template.as_ref().map(|_| {
        let state = state.clone();
        Button::new("template-remove", "Remove")
            .icon(IconName::Trash2)
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Ghost)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_template(None, cx)))
    });
    let (title, body) = match &report.template {
        Some(name) => (
            format!("Starter template: {name}"),
            "Its text never counts as copying. Results update when it changes.",
        ),
        None => (
            "No starter template".to_owned(),
            "Give the notebook, script, or worksheet students started from (any format TATA \
             converts: .ipynb, .py, .docx, .pdf, …) so its text does not count as copying.",
        ),
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .p_3()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(
            Icon::new(if report.template.is_some() {
                IconName::FileCode
            } else {
                IconName::File
            })
            .size(IconSize::Md)
            .color(theme.colors.fg_subtle),
        )
        .child(
            div()
                .flex_1()
                .min_w(gpui_kit::px(240.))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(Caption::new(body)),
        )
        .child(div().flex().gap_1().child(choose).children(remove))
}

fn report_threshold(state: &Entity<AppState>, cx: &App) -> f64 {
    let s = state.read(cx);
    s.pipeline
        .as_ref()
        .zip(s.selected_assignment())
        .and_then(|(p, a)| p.workspace.settings(a).ok())
        .map_or(80.0, |settings| {
            settings.plagiarism.display_threshold * 100.0
        })
}

fn pair_view(
    state: &Entity<AppState>,
    pair: &PairComparison,
    stacked: bool,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let back = {
        let state = state.clone();
        Button::new("compare-back", "All pairs")
            .icon(IconName::ArrowLeft)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.compare(None, cx)))
    };
    div()
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(back)
                .child(Badge::new(format!("{:.0} % similar", pair.score)).tone(Tone::Warning))
                .child(label(
                    IconName::Brush,
                    "Highlighted passages appear in both submissions.",
                    cx,
                )),
        )
        .child(
            div()
                .flex()
                .when(stacked, gpui_kit::Styled::flex_col)
                .gap_4()
                .child(side(&pair.a, "left", cx))
                .child(side(&pair.b, "right", cx)),
        )
        .text_size(theme.text_size(TextSize::Sm))
}

fn side(side: &CompareSide, id: &'static str, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let highlight = HighlightStyle {
        background_color: Some(theme.colors.warning_subtle),
        color: Some(theme.colors.fg),
        ..HighlightStyle::default()
    };
    // Highlight ranges must fall on char boundaries.
    let text = &side.markdown;
    let ranges: Vec<_> = side
        .matches
        .iter()
        .filter(|(s, e)| text.is_char_boundary(*s) && text.is_char_boundary(*e) && s < e)
        .map(|(s, e)| (*s..*e, highlight))
        .collect();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_1p5()
                .font_weight(FontWeight::SEMIBOLD)
                .child(Icon::new(IconName::User).size(IconSize::Sm))
                .child(side.name.clone()),
        )
        .child(
            div()
                .id(SharedString::from(format!("compare-{id}")))
                .h(gpui_kit::px(620.))
                .overflow_y_scroll()
                .p_3()
                .rounded(theme.radius(Radius::Md))
                .border_1()
                .border_color(theme.colors.border)
                .bg(theme.colors.surface)
                .font_family("JetBrains Mono")
                .text_size(theme.text_size(TextSize::Xs))
                .child(StyledText::new(text.clone()).with_highlights(ranges)),
        )
        .when(side.matches.is_empty(), |d| {
            d.child(Caption::new("Nothing shared."))
        })
}
