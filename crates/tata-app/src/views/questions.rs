//! A quiz one question at a time: every student's answer side by side, so
//! grading can be checked for consistency and a rating changed in place.

use ely_core::{
    buttons::{Button, ButtonVariant, SegmentedControl},
    data_display::{Badge, Tone},
    feedback::{EmptyState, Toast},
    forms::{Input, TextInput},
    primitives::{IconName, Severity},
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use ely_documents::MarkdownRenderer;
use gpui_kit::{
    AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_service::{AssignmentKey, QuestionAnswer, QuestionReview};

use crate::state::{AppState, run_io};

/// Which answers are listed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Show {
    #[default]
    All,
    /// Given less than full credit on some criterion.
    LostPoints,
    NotReviewed,
}

pub struct QuestionsView {
    state: Entity<AppState>,
    /// The question shown; the first one until another is picked.
    label: Option<String>,
    /// What was read, for which assignment, question, and grade revision.
    loaded: Option<(AssignmentKey, String, u64, Result<QuestionReview, String>)>,
    loading: bool,
    show: Show,
    /// A version picked to compare answers within it; `None` is every one.
    version: Option<String>,
    /// The reference answer being edited: for which question and version,
    /// the field, and the text saved.
    reference: Option<Reference>,
}

struct Reference {
    label: String,
    item: Option<String>,
    field: Entity<TextInput>,
    saved: String,
}

impl QuestionsView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            label: None,
            loaded: None,
            loading: false,
            show: Show::default(),
            version: None,
            reference: None,
        }
    }

    fn key(&self, cx: &gpui_kit::App) -> Option<AssignmentKey> {
        let (course_id, assignment_id) = self.state.read(cx).selected?;
        Some(AssignmentKey {
            course_id,
            assignment_id,
        })
    }

    /// Reads the question again when the assignment, question, or any grade
    /// changed.
    fn ensure_loaded(&mut self, key: AssignmentKey, cx: &Context<Self>) {
        let s = self.state.read(cx);
        let revision = s.revision;
        let label = self.label.clone().unwrap_or_else(|| "Q1".to_owned());
        let fresh = self
            .loaded
            .as_ref()
            .is_some_and(|(k, l, r, _)| *k == key && *l == label && *r == revision);
        if fresh || self.loading {
            return;
        }
        let Some(service) = s.service.clone() else {
            return;
        };
        self.loading = true;
        run_io(
            cx,
            {
                let label = label.clone();
                async move {
                    service
                        .question_review(key, &label)
                        .map_err(|e| e.to_string())
                }
            },
            move |view: &mut Self, review, cx| {
                view.loading = false;
                view.loaded = Some((key, label, revision, review));
                cx.notify();
            },
        );
    }

    /// Keeps one field for the reference answer of the question (or the
    /// version) on screen, filled with what is saved.
    fn sync_reference(
        &mut self,
        review: &QuestionReview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = self.version.clone();
        let saved = item.as_ref().map_or_else(
            || review.reference.clone(),
            |v| {
                review
                    .versions
                    .iter()
                    .find(|x| x.item_id == *v)
                    .map_or_else(String::new, |x| x.reference.clone())
            },
        );
        if let Some(r) = &mut self.reference
            && r.label == review.label
            && r.item == item
        {
            // Saved elsewhere (or just now): show it unless the TA is typing.
            if r.saved != saved && r.field.read(cx).text() == r.saved {
                r.field.update(cx, |f, cx| f.set_text(saved.clone(), cx));
            }
            r.saved = saved;
            return;
        }
        let text = saved.clone();
        let field = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .multi_line(2, 8)
                .placeholder("What a full answer covers");
            input.set_text(text, cx);
            input
        });
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        self.reference = Some(Reference {
            label: review.label.clone(),
            item,
            field,
            saved,
        });
    }

    fn save_reference(&self, key: AssignmentKey, cx: &Context<Self>) {
        let (Some(r), Some(service)) = (&self.reference, self.state.read(cx).service.clone())
        else {
            return;
        };
        let (label, item) = (r.label.clone(), r.item.clone());
        let text = r.field.read(cx).text().trim().to_owned();
        run_io(
            cx,
            {
                let label = label.clone();
                async move {
                    service
                        .set_quiz_answer(key, &label, item.as_deref(), &text)
                        .map_err(|e| e.to_string())
                }
            },
            move |view: &mut Self, result, cx| {
                let toast = match result {
                    Ok(k) => Toast::new(format!("Saved the reference answer for {label}"))
                        .body(if k.missing.is_empty() {
                            "Its answers are graded again on the next run.".to_owned()
                        } else {
                            format!(
                                "Its answers are graded again on the next run. Still without \
                                 one: {}.",
                                k.missing.join(", ")
                            )
                        })
                        .severity(Severity::Success),
                    Err(e) => Toast::new("Not saved").body(e).severity(Severity::Danger),
                };
                view.state.update(cx, |s, cx| {
                    s.revision += 1;
                    s.toast(toast, cx);
                });
            },
        );
    }

    fn pick(&mut self, label: &str, cx: &mut Context<Self>) {
        self.label = Some(label.to_owned());
        self.version = None;
        cx.notify();
    }

    fn shown<'a>(&self, review: &'a QuestionReview) -> Vec<&'a QuestionAnswer> {
        review
            .students
            .iter()
            .filter(|s| self.version.as_ref().is_none_or(|v| *v == s.item_id))
            .filter(|s| match self.show {
                Show::All => true,
                Show::LostPoints => s.criteria.iter().any(|c| c.points < c.max_points),
                Show::NotReviewed => !s.reviewed,
            })
            .collect()
    }
}

impl Render for QuestionsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(key) = self.key(cx) else {
            return div();
        };
        self.ensure_loaded(key, cx);
        let review = match self.loaded.as_ref().map(|(_, _, _, r)| r) {
            None => return div().child(Caption::new("Reading the answers…")),
            Some(Err(e)) => {
                return div().child(
                    EmptyState::new("questions-error", IconName::ListChecks, "No questions yet")
                        .body(e.clone()),
                );
            }
            Some(Ok(review)) => review.clone(),
        };
        self.sync_reference(&review, window, cx);
        let shown = self.shown(&review);
        let order: Vec<u64> = shown.iter().map(|s| s.student_id).collect();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(question_bar(&review, cx))
            .child(prompt_card(&review, self.version.as_deref(), cx))
            .children(self.reference.as_ref().map(|r| reference_card(r, key, cx)))
            .when(review.graded_by.is_empty(), |d| {
                d.child(Caption::new(format!(
                    "No rubric criterion is for {0}, so it is graded with the whole quiz. In the \
                     Library, set a criterion's question to {0} to grade each answer on its own.",
                    review.label
                )))
            })
            .child(distribution(&review, cx))
            .child(filter_bar(self, &review, shown.len(), cx))
            .children(
                shown
                    .iter()
                    .map(|s| answer_card(&self.state, key, s, &review, &order, cx)),
            )
            .when(shown.is_empty(), |d| {
                d.child(Caption::new("No answer matches this filter."))
            })
    }
}

/// One button per question, the current one raised.
fn question_bar(review: &QuestionReview, cx: &Context<QuestionsView>) -> impl IntoElement {
    let mut row = div().flex().flex_wrap().gap_1();
    for label in &review.labels {
        let current = *label == review.label;
        let pick = label.clone();
        row = row.child(
            Button::new(
                SharedString::from(format!("question-{label}")),
                label.clone(),
            )
            .size(ControlSize::Sm)
            .variant(if current {
                ButtonVariant::Secondary
            } else {
                ButtonVariant::Ghost
            })
            .on_click(cx.listener(move |view, _, _, cx| view.pick(&pick, cx))),
        );
    }
    row
}

/// The question as students saw it: one version, or the picked one.
fn prompt_card(
    review: &QuestionReview,
    version: Option<&str>,
    cx: &Context<QuestionsView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let prompt = version
        .and_then(|v| review.versions.iter().find(|x| x.item_id == v))
        .or_else(|| (review.versions.len() == 1).then(|| &review.versions[0]));
    div()
        .p_3()
        .rounded(theme.radius(Radius::Md))
        .border_1()
        .border_color(theme.colors.border)
        .map(|d| match prompt {
            Some(p) => d.child(MarkdownRenderer::new(
                SharedString::from(format!("question-prompt-{}", p.item_id)),
                SharedString::from(p.prompt.clone()),
            )),
            None => d.child(Caption::new(format!(
                "{} versions of this question were given out. Pick one below to read it and \
                 compare only the answers to it.",
                review.versions.len()
            ))),
        })
}

/// The reference answer for the question (or the version picked), saved
/// on request.
fn reference_card(
    r: &Reference,
    key: AssignmentKey,
    cx: &Context<QuestionsView>,
) -> impl IntoElement {
    let changed = r.field.read(cx).text().trim() != r.saved.trim();
    let help = if r.item.is_some() {
        "Added to the question's answer for students who got this version."
    } else {
        "What a full answer covers. The model treats it as one acceptable answer, not the only \
         one; it applies to every version."
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(if r.item.is_some() {
                            "Reference answer for this version"
                        } else {
                            "Reference answer"
                        }),
                )
                .child(
                    Button::new("save-reference", "Save")
                        .icon(IconName::Check)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Secondary)
                        .disabled(!changed)
                        .on_click(cx.listener(move |view, _, _, cx| view.save_reference(key, cx))),
                ),
        )
        .child(Caption::new(help))
        .child(Input::new(&r.field).size(ControlSize::Sm))
}

/// How each criterion of this question was rated across the class.
fn distribution(review: &QuestionReview, cx: &Context<QuestionsView>) -> impl IntoElement {
    let theme = cx.theme();
    let graded = review.students.iter().filter(|s| !s.criteria.is_empty());
    let blank = review
        .students
        .iter()
        .filter(|s| s.answer.is_none())
        .count();
    let mut counts: Vec<(String, Vec<(String, usize)>)> = Vec::new();
    for student in graded {
        for c in &student.criteria {
            let at = counts
                .iter()
                .position(|(n, _)| *n == c.name)
                .unwrap_or_else(|| {
                    counts.push((
                        c.name.clone(),
                        c.levels.iter().map(|l| (l.clone(), 0)).collect(),
                    ));
                    counts.len() - 1
                });
            let entry = &mut counts[at];
            if let Some(level) = entry.1.iter_mut().find(|(l, _)| *l == c.rating) {
                level.1 += 1;
            }
        }
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .text_size(theme.text_size(TextSize::Sm))
        .children(counts.into_iter().map(|(name, levels)| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(div().font_weight(FontWeight::MEDIUM).child(name))
                .children(
                    levels
                        .into_iter()
                        .map(|(l, n)| Badge::new(format!("{l} {n}")).tone(Tone::Neutral)),
                )
        }))
        .child(Caption::new({
            let n = review.students.len();
            format!(
                "{n} {} · {blank} left blank",
                if n == 1 { "answer" } else { "answers" }
            )
        }))
}

fn filter_bar(
    view: &QuestionsView,
    review: &QuestionReview,
    shown: usize,
    cx: &Context<QuestionsView>,
) -> impl IntoElement {
    let show = match view.show {
        Show::All => "all",
        Show::LostPoints => "lost",
        Show::NotReviewed => "unreviewed",
    };
    let mut versions = div().flex().flex_wrap().gap_1();
    if review.versions.len() > 1 {
        let all = view.version.is_none();
        versions = versions.child(
            Button::new("version-all", "Every version")
                .size(ControlSize::Sm)
                .variant(if all {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(cx.listener(|view, _, _, cx| {
                    view.version = None;
                    cx.notify();
                })),
        );
        for (i, v) in review.versions.iter().enumerate() {
            let count = review
                .students
                .iter()
                .filter(|s| s.item_id == v.item_id)
                .count();
            let item = v.item_id.clone();
            let current = view.version.as_deref() == Some(item.as_str());
            versions = versions.child(
                Button::new(
                    SharedString::from(format!("version-{item}")),
                    format!("Version {} ({count})", i + 1),
                )
                .size(ControlSize::Sm)
                .variant(if current {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.version = Some(item.clone());
                    cx.notify();
                })),
            );
        }
    }
    div().flex().flex_col().gap_2().child(versions).child(
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                SegmentedControl::new("questions-show", show)
                    .segment("all", "All", None)
                    .segment("lost", "Lost points", None)
                    .segment("unreviewed", "Not reviewed", None)
                    .on_change(cx.listener(|view, v: &SharedString, _, cx| {
                        view.show = match v.as_ref() {
                            "lost" => Show::LostPoints,
                            "unreviewed" => Show::NotReviewed,
                            _ => Show::All,
                        };
                        cx.notify();
                    })),
            )
            .child(Caption::new(format!("{shown} shown"))),
    )
}

/// One student's answer, with a control per criterion to change its rating.
fn answer_card(
    state: &Entity<AppState>,
    key: AssignmentKey,
    student: &QuestionAnswer,
    review: &QuestionReview,
    order: &[u64],
    cx: &Context<QuestionsView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let id = student.student_id;
    let version = review
        .versions
        .iter()
        .position(|v| v.item_id == student.item_id)
        .filter(|_| review.versions.len() > 1)
        .map(|i| format!("Version {}", i + 1));
    let open = {
        let state = state.clone();
        let order = order.to_vec();
        Button::new(SharedString::from(format!("open-{id}")), "Open")
            .icon(IconName::ArrowUpRight)
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Ghost)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.review_in(id, &order, cx)))
    };
    let mut ratings = div().flex().flex_col().gap_2();
    for c in &student.criteria {
        let state = state.clone();
        let criterion = c.criterion.clone();
        let mut control = SegmentedControl::new(
            SharedString::from(format!("rate-{id}-{}", c.criterion)),
            SharedString::from(c.rating.clone()),
        );
        for level in c.levels.iter().rev() {
            control = control.segment(
                SharedString::from(level.clone()),
                SharedString::from(level.clone()),
                None,
            );
        }
        let feedback = c.feedback.clone();
        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .child(format!("{} · {:.1}/{:.1}", c.name, c.points, c.max_points)),
            )
            .child(control.on_change(move |v: &SharedString, _, cx| {
                let rating = v.to_string();
                let criterion = criterion.clone();
                state.update(cx, |s, cx| {
                    s.set_rating(key, id, &criterion, rating, cx);
                });
            }))
            .when(c.edit.is_some(), |d| {
                d.child(Badge::new("edited").tone(Tone::Info))
            });
        // Below the row, so a long comment wraps instead of running off.
        ratings = ratings.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(row)
                .when_some(feedback, |d, f| {
                    d.child(div().w_full().child(Caption::new(f)))
                }),
        );
    }
    div()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(theme.radius(Radius::Md))
        .border_1()
        .border_color(theme.colors.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(student.name.clone()),
                )
                .when_some(version, |d, v| d.child(Badge::new(v).tone(Tone::Neutral)))
                .when(student.reviewed, |d| {
                    d.child(Badge::new("reviewed").tone(Tone::Success))
                })
                .child(div().flex_1())
                .child(open),
        )
        .child(match &student.answer {
            Some(text) => div()
                .max_h(px(320.))
                .overflow_hidden()
                .child(MarkdownRenderer::new(
                    SharedString::from(format!("answer-text-{id}")),
                    SharedString::from(text.clone()),
                )),
            None => div().child(Caption::new("No answer.")),
        })
        .map(|d| {
            if student.criteria.is_empty() {
                d.child(Caption::new("Not graded yet."))
            } else {
                d.child(ratings)
            }
        })
}
