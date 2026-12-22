//! A quiz one question at a time: every student's answer side by side, so
//! grading can be checked for consistency and a rating changed in place.

use ely_core::{
    buttons::{Button, ButtonVariant, SegmentedControl},
    data_display::{Badge, Tone},
    feedback::EmptyState,
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use ely_documents::MarkdownRenderer;
use gpui_kit::{
    Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use tata_core::workspace::Source;
use tata_service::{
    AssignmentKey, QuestionAnswer, QuestionReview, QuizPublishOptions, QuizPublishReport,
};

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
    /// The last dry run (or send) of per-question scores to a classic quiz.
    publish: Option<Result<QuizPublishReport, String>>,
    /// A dry run or send on its way.
    publishing: bool,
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
            publish: None,
            publishing: false,
        }
    }

    /// The selected assignment's source, as the workspace has it.
    fn source(&self, cx: &gpui_kit::App) -> Option<Source> {
        let s = self.state.read(cx);
        let (course_id, assignment_id) = s.selected?;
        s.courses
            .iter()
            .find(|n| n.course.id == course_id)?
            .assignments
            .iter()
            .find(|a| a.id == assignment_id)
            .map(|a| a.source)
    }

    /// Asks before writing scores to students' quiz attempts on Canvas.
    fn confirm_send(&self, key: AssignmentKey, plan: String, cx: &mut Context<Self>) {
        let Some(Ok(report)) = &self.publish else {
            return;
        };
        let view = cx.entity().downgrade();
        let message = format!(
            "This writes {} question score(s) and comment(s) to {} student(s)' quiz attempts on \
             Canvas, and Canvas recomputes their quiz grades from them. Students see them as \
             the quiz's grade posting allows.",
            report.rows.len(),
            report.students
        );
        let label = format!("Send to {} student(s)", report.students);
        self.state.update(cx, |s, cx| {
            s.ask(
                crate::state::Confirm {
                    title: "Send question scores to Canvas?".into(),
                    message: message.into(),
                    label: label.into(),
                    run: std::rc::Rc::new(move |_, cx| {
                        let plan = plan.clone();
                        let view = view.clone();
                        // After the state's update: the view updates itself.
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |view, cx| view.publish(key, Some(plan), cx));
                        });
                    }),
                },
                cx,
            );
        });
    }

    /// A dry run, or (with the dry run's plan id) the send itself.
    fn publish(&mut self, key: AssignmentKey, plan_id: Option<String>, cx: &mut Context<Self>) {
        let Some(service) = self.state.read(cx).service.clone() else {
            return;
        };
        self.publishing = true;
        cx.notify();
        let options = QuizPublishOptions {
            confirm: plan_id.is_some(),
            plan_id,
            student: None,
        };
        run_io(
            cx,
            async move {
                service
                    .publish_quiz_questions(key, &options)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, report, cx| {
                view.publishing = false;
                if let Ok(r) = &report
                    && let Some(sent) = r.sent
                {
                    let failed = r.failed.len();
                    view.state.update(cx, |s, cx| {
                        s.toast(
                            ely_core::feedback::Toast::new(format!(
                                "Sent {sent} student(s)' question scores"
                            ))
                            .body(if failed == 0 {
                                "Canvas totals each attempt from its questions.".to_owned()
                            } else {
                                format!("{failed} failed; see the list on the Questions tab.")
                            })
                            .severity(if failed == 0 {
                                ely_core::primitives::Severity::Success
                            } else {
                                ely_core::primitives::Severity::Warning
                            }),
                            cx,
                        );
                    });
                }
                view.publish = Some(report);
                cx.notify();
            },
        );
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        let shown = self.shown(&review);
        let order: Vec<u64> = shown.iter().map(|s| s.student_id).collect();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(question_bar(&review, cx))
            .child(canvas_card(self, key, self.source(cx).as_ref(), cx))
            .child(prompt_card(&review, self.version.as_deref(), cx))
            .when(review.graded_by.is_empty(), |d| {
                d.child(Caption::new(format!(
                    "No rubric criterion is for {0}, so it is graded with the whole quiz. Give \
                     criteria question = \"{0}\" to grade each answer on its own.",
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

/// Where per-question scores go on Canvas: sent to a classic quiz after a
/// dry run, or exported for a New Quiz.
fn canvas_card(
    view: &QuestionsView,
    key: AssignmentKey,
    source: Option<&Source>,
    cx: &Context<QuestionsView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let card = div()
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(theme.radius(Radius::Md))
        .bg(theme.colors.surface);
    let Some(Source::Quiz {
        quiz_id: Some(_), ..
    }) = source
    else {
        return card.child(Caption::new(
            "Canvas takes no per-question scores for a New Quiz through its API. Export (in the \
             header) writes quiz-questions.csv with each question's points and comment, to enter \
             in the quiz's grader.",
        ));
    };
    let check = Button::new("quiz-publish-check", "Check what would be sent")
        .icon(IconName::Eye)
        .size(ControlSize::Sm)
        .variant(ButtonVariant::Secondary)
        .loading(view.publishing)
        .on_click(cx.listener(move |view, _, _, cx| view.publish(key, None, cx)));
    let mut card = card
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child("Question scores on Canvas"),
        )
        .child(Caption::new(
            "Each graded question's score and comment go to the student's quiz attempt; Canvas \
             totals the attempt. Nothing is sent until you confirm the dry run.",
        ))
        .child(div().flex().gap_2().child(check));
    match &view.publish {
        None => {}
        Some(Err(e)) => {
            card = card.child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(theme.colors.danger)
                    .child(e.clone()),
            );
        }
        Some(Ok(r)) => {
            card = card
                .children(
                    r.scaled
                        .iter()
                        .map(|n| Caption::new(format!("Scaled: {n}."))),
                )
                .children(
                    r.skipped
                        .iter()
                        .map(|(name, why)| Caption::new(format!("Skipped {name}: {why}."))),
                )
                .children(
                    r.failed
                        .iter()
                        .map(|(name, why)| Caption::new(format!("Failed {name}: {why}"))),
                );
            if r.sent.is_none() && r.students > 0 {
                let plan = r.plan_id.clone();
                card = card.child(
                    div().flex().child(
                        Button::new(
                            "quiz-publish-send",
                            format!(
                                "Send {} score(s) for {} student(s)",
                                r.rows.len(),
                                r.students
                            ),
                        )
                        .icon(IconName::Upload)
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .loading(view.publishing)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.confirm_send(key, plan.clone(), cx);
                        })),
                    ),
                );
            } else if r.sent.is_none() {
                card = card.child(Caption::new("Nothing to send."));
            }
        }
    }
    card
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
        .child(Caption::new(format!(
            "{} answers · {blank} left blank",
            review.students.len()
        )))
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
        ratings = ratings.child(
            div()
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
                })
                .when_some(c.feedback.clone(), |d, f| d.child(Caption::new(f))),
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
