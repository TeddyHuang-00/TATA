//! Per-question scores for a quiz on Canvas: sent to a classic quiz's
//! attempts after a dry run, or exported for a New Quiz.

use ely_core::{
    buttons::{Button, ButtonVariant},
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    Context, Entity, FontWeight, IntoElement, ParentElement, Render, Styled, Window, div,
};
use tata_core::workspace::Source;
use tata_service::{AssignmentKey, QuizPublishOptions, QuizPublishReport};

use crate::state::{AppState, run_io};

pub struct QuizSendView {
    state: Entity<AppState>,
    /// The last dry run (or send), and the assignment it was for.
    publish: Option<Result<QuizPublishReport, String>>,
    checked_for: Option<AssignmentKey>,
    /// A dry run or send on its way.
    publishing: bool,
}

impl QuizSendView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            publish: None,
            checked_for: None,
            publishing: false,
        }
    }

    fn key(&self, cx: &gpui_kit::App) -> Option<AssignmentKey> {
        let (course_id, assignment_id) = self.state.read(cx).selected?;
        Some(AssignmentKey {
            course_id,
            assignment_id,
        })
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
                                format!("{failed} failed; see the list on the Publish tab.")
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
}

impl Render for QuizSendView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(key) = self.key(cx) else {
            return div();
        };
        let source = self.source(cx);
        let classic = matches!(source, Some(Source::Quiz { quiz_id: Some(_) }));
        // A classic quiz's dry run reads Canvas as soon as the tab shows.
        if self.checked_for != Some(key) {
            self.checked_for = Some(key);
            self.publish = None;
            if classic {
                self.publish(key, None, cx);
            }
        }
        div().child(canvas_card(self, key, source.as_ref(), cx))
    }
}

/// Where per-question scores go on Canvas: sent to a classic quiz after a
/// dry run, or exported for a New Quiz.
fn canvas_card(
    view: &QuizSendView,
    key: AssignmentKey,
    source: Option<&Source>,
    cx: &Context<QuizSendView>,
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
        let state = view.state.clone();
        let export = Button::new("quiz-export", "Export question scores")
            .icon(IconName::Download)
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Secondary)
            .on_click(move |_, _, cx| {
                state.update(cx, |s, cx| {
                    if let Some(a) = s.selected_assignment().cloned() {
                        s.export(&a, cx);
                    }
                });
            });
        return card
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Question scores"),
            )
            .child(Caption::new(
                "Canvas takes no per-question scores for a New Quiz through its API. Export \
                 writes quiz-questions.csv with each question's points and comment, to enter in \
                 the quiz's grader (SpeedGrader).",
            ))
            .child(div().flex().child(export));
    };
    let check = Button::new("quiz-publish-check", "Check again")
        .icon(IconName::Eye)
        .size(ControlSize::Sm)
        .variant(ButtonVariant::Secondary)
        .loading(view.publishing)
        .on_click(cx.listener(move |view, _, _, cx| view.publish(key, None, cx)));
    let mut card = card
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .child("Send question scores"),
        )
        .child(Caption::new(
            "Each graded question's score and comment go to the student's quiz attempt, and \
             Canvas totals the attempt. This is the way to grade a quiz on Canvas.",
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
