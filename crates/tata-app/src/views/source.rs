//! What an assignment grades: files handed in, a discussion topic's posts,
//! or a quiz. Shown on the assignment's Settings tab, where an assignment
//! that collects nothing itself can be linked to a discussion topic.

use ely_core::{
    buttons::{Button, ButtonVariant},
    feedback::Toast,
    forms::{Choice, Select},
    primitives::{IconName, Severity},
    theme::{ActiveTheme, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use tata_core::workspace::{Assignment, Source};
use tata_service::{AssignmentKey, CanvasDiscussion};

use crate::state::{AppState, run_io};

pub struct SourceView {
    state: Entity<AppState>,
    /// The course whose topics are listed, and what reading them gave.
    topics: Option<(u64, Result<Vec<CanvasDiscussion>, String>)>,
    loading: bool,
    /// A link or unlink on its way.
    saving: bool,
}

impl SourceView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            topics: None,
            loading: false,
            saving: false,
        }
    }

    fn assignment(&self, cx: &gpui_kit::App) -> Option<Assignment> {
        let s = self.state.read(cx);
        let (course_id, assignment_id) = s.selected?;
        s.courses
            .iter()
            .find(|n| n.course.id == course_id)?
            .assignments
            .iter()
            .find(|a| a.id == assignment_id)
            .cloned()
    }

    /// Reads the course's topics once per course (Canvas is only asked when
    /// the card is shown).
    fn ensure_topics(&mut self, course_id: u64, cx: &Context<Self>) {
        if self.loading || self.topics.as_ref().is_some_and(|(c, _)| *c == course_id) {
            return;
        }
        let Some(service) = self.state.read(cx).service.clone() else {
            return;
        };
        self.loading = true;
        run_io(
            cx,
            async move {
                service
                    .canvas_discussions(course_id)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, topics, cx| {
                view.loading = false;
                view.topics = Some((course_id, topics));
                cx.notify();
            },
        );
    }

    fn link(&mut self, key: AssignmentKey, topic: Option<u64>, cx: &mut Context<Self>) {
        let Some(service) = self.state.read(cx).service.clone() else {
            return;
        };
        self.saving = true;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .link_discussion(key, topic)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                view.saving = false;
                // The topics' "used by" changed.
                view.topics = None;
                view.state.update(cx, |s, cx| {
                    match result {
                        Ok(_) => s.toast(
                            Toast::new(if topic.is_some() {
                                "Graded from the discussion"
                            } else {
                                "Graded from handed-in work"
                            })
                            .body("Fetch again to read the students' work.")
                            .severity(Severity::Success),
                            cx,
                        ),
                        Err(e) => s.fail(&e, cx),
                    }
                    s.reload(cx);
                });
            },
        );
    }
}

impl Render for SourceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(assignment) = self.assignment(cx) else {
            return div();
        };
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        if !matches!(assignment.source, Source::Quiz { .. }) {
            self.ensure_topics(key.course_id, cx);
        }
        let theme = cx.theme();
        let topics = self
            .topics
            .as_ref()
            .filter(|(c, _)| *c == key.course_id)
            .map(|(_, t)| t);
        let title_of = |id: u64| {
            topics
                .and_then(|t| t.as_ref().ok())
                .and_then(|list| list.iter().find(|t| t.id == id))
                .map_or_else(|| format!("topic {id}"), |t| format!("“{}”", t.title))
        };
        let what = match assignment.source {
            Source::Submission => {
                "The files, text, or links students hand in on this assignment.".to_owned()
            }
            Source::Discussion { topic_id } => format!(
                "Each student's posts and replies in {}, with what they answered as context.",
                title_of(topic_id)
            ),
            Source::Quiz { quiz_id: Some(_) } => {
                "Students' answers to this quiz, read from Canvas on each fetch.".to_owned()
            }
            Source::Quiz { quiz_id: None } => {
                "Students' answers to this New Quizzes quiz, from its exported report.".to_owned()
            }
        };
        let mut card = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .mb_4()
            .rounded(theme.radius(Radius::Lg))
            .border_1()
            .border_color(theme.colors.border)
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Md))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What is graded"),
            )
            .child(div().text_size(theme.text_size(TextSize::Sm)).child(what));

        if assignment.standalone {
            return card.child(Caption::new(
                "No Canvas assignment grades this topic: its grades and feedback stay here and \
                 are never published.",
            ));
        }
        if matches!(assignment.source, Source::Quiz { .. }) {
            let state = self.state.clone();
            return card
                .child(Caption::new(
                    "Each answer is graded on its own when the rubric groups criteria by question \
                     (question = \"Q1\"), with the reference written for the version the student \
                     saw.",
                ))
                .child(
                    div().flex().child(
                        Button::new("quiz-key", "Reference answers…")
                            .icon(IconName::FileText)
                            .variant(ButtonVariant::Secondary)
                            .size(ely_core::theme::ControlSize::Sm)
                            .on_click(move |_, _, cx| open_key(&state, key, cx)),
                    ),
                );
        }
        let picker = match topics {
            None => Caption::new("Reading the course's discussions…").into_any_element(),
            Some(Err(e)) => {
                Caption::new(format!("Cannot list discussions: {e}")).into_any_element()
            }
            Some(Ok(list)) if list.is_empty() => {
                Caption::new("This course has no discussions.").into_any_element()
            }
            Some(Ok(list)) => {
                let choices = list.iter().map(|t| {
                    let mut label = t.title.clone();
                    if t.group {
                        label.push_str(" · group");
                    }
                    if t.assignment_id.is_some_and(|a| a != assignment.id) {
                        label.push_str(" · graded elsewhere");
                    }
                    Choice::new(t.id.to_string(), label)
                });
                let mut select = Select::new("source-topic", choices)
                    .label("Grade from a discussion")
                    .placeholder("Choose a topic…")
                    .disabled(self.saving)
                    .on_change(cx.listener(move |view, value: &SharedString, _, cx| {
                        if let Ok(topic) = value.parse() {
                            view.link(key, Some(topic), cx);
                        }
                    }));
                if let Source::Discussion { topic_id } = assignment.source {
                    select = select.selected(topic_id.to_string());
                }
                div().max_w(px(420.)).child(select).into_any_element()
            }
        };
        card = card.child(picker);
        card.when(
            matches!(assignment.source, Source::Discussion { .. }),
            |card| {
                card.child(
                    div().flex().child(
                        Button::new("source-unlink", "Grade handed-in work instead")
                            .icon(IconName::FileText)
                            .variant(ButtonVariant::Ghost)
                            .disabled(self.saving)
                            .on_click(cx.listener(move |view, _, _, cx| view.link(key, None, cx))),
                    ),
                )
            },
        )
    }
}

/// Writes the quiz's key file when missing, opens it, and says what is still
/// without a reference.
fn open_key(state: &Entity<AppState>, key: AssignmentKey, cx: &mut App) {
    let Some(service) = state.read(cx).service.clone() else {
        return;
    };
    match service.quiz_key(key) {
        Ok(k) => {
            cx.open_with_system(std::path::Path::new(&k.path));
            let body = if k.missing.is_empty() {
                "Every question has a reference answer.".to_owned()
            } else {
                format!(
                    "No reference yet for {}; those are graded from the rubric alone.",
                    k.missing.join(", ")
                )
            };
            state.update(cx, |s, cx| {
                s.toast(
                    Toast::new(if k.created {
                        "Key file written: fill in the answers"
                    } else {
                        "Key file opened"
                    })
                    .body(body)
                    .severity(Severity::Info),
                    cx,
                );
            });
        }
        Err(e) => state.update(cx, |s, cx| s.fail(&e.to_string(), cx)),
    }
}
