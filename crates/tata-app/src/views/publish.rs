//! The publish tab: a dry run of sending grades to Canvas, the choices that
//! shape it, and a two-step confirmation that sends exactly what was shown.

use std::time::Instant;

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    feedback::Toast,
    forms::Switch,
    primitives::{Icon, IconName, Severity},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_service::{AssignmentKey, GradeAccess, PublishOptions, PublishReport};

use crate::{
    state::{AppState, run_io},
    views::widgets::{label, message_block, tag},
};

enum Phase {
    Idle,
    Planning,
    Planned(Box<PublishReport>),
    /// The send button was clicked once; the next click sends.
    Armed(Box<PublishReport>),
    Sending(Box<PublishReport>),
    Sent(Box<PublishReport>),
    /// The error, and whether it came from a send (which may have written
    /// to Canvas before failing).
    Failed(String, bool),
}

pub struct PublishView {
    state: Entity<AppState>,
    /// A quiz's per-question scores, shown first for quizzes.
    quiz: Entity<crate::views::quiz_send::QuizSendView>,
    phase: Phase,
    /// Assignment and student the shown plan was made for.
    planned_for: Option<(u64, u64, Option<u64>)>,
    /// The choices the TA made on this page (never `confirm`).
    options: PublishOptions,
    checked_at: Option<Instant>,
    /// Why the page re-planned on its own (the plan changed before a send).
    notice: Option<String>,
    /// Counts checks and sends, so an answer to an older one is not shown.
    asked: u64,
    /// The state revision the shown plan was made at.
    planned_at: u64,
    /// A quiz's total-per-student section is open (it starts closed: a
    /// quiz is graded per question).
    totals_open: bool,
}

impl PublishView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let quiz = cx.new(|cx| crate::views::quiz_send::QuizSendView::new(state.clone(), cx));
        Self {
            state,
            quiz,
            phase: Phase::Idle,
            planned_for: None,
            options: PublishOptions::default(),
            checked_at: None,
            notice: None,
            asked: 0,
            planned_at: 0,
            totals_open: false,
        }
    }

    fn key(&self, cx: &App) -> Option<AssignmentKey> {
        self.state
            .read(cx)
            .selected
            .map(|(course_id, assignment_id)| AssignmentKey {
                course_id,
                assignment_id,
            })
    }

    /// Which (assignment, student) the page should show now.
    fn target(&self, cx: &App) -> Option<(u64, u64, Option<u64>)> {
        let state = self.state.read(cx);
        let (course, assignment) = state.selected?;
        let student = state
            .publish_student
            .filter(|(a, _)| *a == assignment)
            .map(|(_, s)| s);
        Some((course, assignment, student))
    }

    /// Runs the dry run (reads Canvas only).
    fn plan(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        self.phase = Phase::Planning;
        self.planned_at = self.state.read(cx).revision;
        self.asked += 1;
        let asked = self.asked;
        let options = PublishOptions {
            confirm: false,
            plan_id: None,
            ..self.options.clone()
        };
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .publish_grades(key, options)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                // Another assignment or other options were asked for since.
                if view.asked != asked {
                    return;
                }
                view.checked_at = Some(Instant::now());
                view.phase = match result {
                    Ok(report) => Phase::Planned(Box::new(report)),
                    Err(e) => Phase::Failed(e, false),
                };
                cx.notify();
            },
        );
    }

    /// Changes one choice and plans again with it.
    fn set_option(&mut self, change: impl FnOnce(&mut PublishOptions), cx: &mut Context<Self>) {
        // A send keeps the choices it was confirmed with.
        if matches!(self.phase, Phase::Sending(_)) {
            return;
        }
        change(&mut self.options);
        self.notice = None;
        self.plan(cx);
    }

    /// Sends the plan on screen — only reachable from the armed state.
    fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        let Phase::Armed(reviewed) = std::mem::replace(&mut self.phase, Phase::Idle) else {
            return;
        };
        let options = PublishOptions {
            confirm: true,
            plan_id: Some(reviewed.plan_id.clone()),
            ..self.options.clone()
        };
        self.phase = Phase::Sending(reviewed);
        self.asked += 1;
        let asked = self.asked;
        let name = self
            .state
            .read(cx)
            .selected_assignment()
            .map_or_else(String::new, |a| a.name.clone());
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .publish_grades(key, options)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                // The Students tab shows what Canvas has now.
                view.state.update(cx, |s, cx| {
                    s.canvas_revision += 1;
                    cx.notify();
                });
                if view.asked != asked {
                    // The TA moved on: say how it went without taking over.
                    view.state
                        .update(cx, |s, cx| s.toast(sent_toast(&name, &result), cx));
                    return;
                }
                match result {
                    Ok(report) => view.phase = Phase::Sent(Box::new(report)),
                    // Something moved since the review: show the new plan
                    // and say why, rather than a dead end.
                    Err(e) if e.contains("plan changed") => {
                        view.notice = Some(e);
                        view.plan(cx);
                    }
                    Err(e) => view.phase = Phase::Failed(e, true),
                }
                cx.notify();
            },
        );
    }

    /// Changes who sees the grades on Canvas, then checks again. Releasing or
    /// hiding changes what students see, so it asks first.
    fn grade_access(&mut self, access: GradeAccess, cx: &mut Context<Self>) {
        let Some(key) = self.key(cx) else {
            return;
        };
        let (title, message, label) = match access {
            GradeAccess::Hold => {
                self.apply_access(key, access, cx);
                return;
            }
            GradeAccess::Hide => (
                "Hide grades from students?",
                "Students who can see their grade for this assignment on Canvas stop seeing it \
                 until you release grades again.",
                "Hide grades",
            ),
            GradeAccess::Release => (
                "Release grades to students?",
                "Every student graded on Canvas sees their grade, rubric, and comments for this \
                 assignment, and Canvas may notify them.",
                "Release grades",
            ),
        };
        let view = cx.entity().downgrade();
        self.state.update(cx, |s, cx| {
            s.ask(
                crate::state::Confirm {
                    title: title.into(),
                    message: message.into(),
                    label: label.into(),
                    run: std::rc::Rc::new(move |_, cx| {
                        let view = view.clone();
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |v, cx| v.apply_access(key, access, cx));
                        });
                    }),
                },
                cx,
            );
        });
    }

    fn apply_access(&mut self, key: AssignmentKey, access: GradeAccess, cx: &mut Context<Self>) {
        let Some(service) = self.state.read(cx).service.clone() else {
            return;
        };
        self.phase = Phase::Planning;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .set_grade_access(key, access)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                let toast = match result {
                    Ok(report) => Toast::new(report.message).severity(Severity::Success),
                    Err(e) => Toast::new("Canvas did not change")
                        .body(e)
                        .severity(Severity::Danger),
                };
                view.state.update(cx, |s, cx| {
                    s.canvas_revision += 1;
                    s.toast(toast, cx);
                });
                view.notice = None;
                view.plan(cx);
            },
        );
    }

    fn arm(&mut self, armed: bool, cx: &mut Context<Self>) {
        self.phase = match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Planned(r) if armed => Phase::Armed(r),
            Phase::Armed(r) if !armed => Phase::Planned(r),
            other => other,
        };
        cx.notify();
    }

    /// Whether grades or settings changed here since the plan was made. A run
    /// in progress changes them all the time, so it is waited out.
    fn outdated(&self, cx: &App) -> bool {
        let s = self.state.read(cx);
        matches!(
            self.phase,
            Phase::Planned(_) | Phase::Armed(_) | Phase::Failed(_, false)
        ) && s.revision != self.planned_at
            && s.selected
                .is_some_and(|(_, a)| !s.is_running(a) && s.running_elsewhere(a).is_none())
    }

    fn checked(&self) -> Option<String> {
        let minutes = self.checked_at?.elapsed().as_secs() / 60;
        Some(match minutes {
            0 => "Checked just now".to_owned(),
            1 => "Checked a minute ago".to_owned(),
            n => format!("Checked {n} minutes ago"),
        })
    }
}

impl Render for PublishView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let target = self.target(cx);
        if target != self.planned_for {
            // Another assignment starts from the defaults; another student
            // keeps the TA's choices.
            if target.map(|t| (t.0, t.1)) != self.planned_for.map(|t| (t.0, t.1)) {
                self.options = PublishOptions::default();
                self.notice = None;
            }
            self.options.student = target.and_then(|t| t.2);
            self.planned_for = target;
            self.plan(cx);
        } else if self.outdated(cx) {
            if matches!(self.phase, Phase::Armed(_)) {
                self.notice = Some(
                    "Grades or settings changed here, so the plan was made again. Read it before \
                     sending."
                        .to_owned(),
                );
            }
            self.plan(cx);
        }
        let theme = cx.theme();
        let busy = matches!(self.phase, Phase::Planning | Phase::Sending(_));
        let refresh = Button::new("publish-refresh", "Check again")
            .icon(IconName::RefreshCw)
            .variant(ButtonVariant::Ghost)
            .disabled(busy)
            .on_click(cx.listener(|view, _, _, cx| {
                view.notice = None;
                view.plan(cx);
            }));
        let only = self.options.student.map(|student| {
            let name = match &self.phase {
                Phase::Planned(r) | Phase::Armed(r) | Phase::Sending(r) | Phase::Sent(r) => r
                    .grades
                    .iter()
                    .map(|g| (g.student_id, g.name.clone()))
                    .find(|(id, _)| *id == student)
                    .map_or_else(|| format!("student {student}"), |(_, n)| n),
                _ => format!("student {student}"),
            };
            let state = self.state.clone();
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(tag(IconName::User, format!("Only {name}"), Tone::Info, cx))
                .child(
                    Button::new("publish-all-students", "All students")
                        .icon(IconName::X)
                        .variant(ButtonVariant::Ghost)
                        .size(ControlSize::Sm)
                        .on_click(move |_, _, cx| {
                            state.update(cx, |s, cx| {
                                s.publish_student = None;
                                cx.notify();
                            });
                        }),
                )
        });
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(refresh)
            .when_some(self.checked(), |d, text| d.child(Caption::new(text)))
            .children(only);

        let notice = self.notice.as_ref().map(|text| {
            div()
                .p_4()
                .rounded(theme.radius(Radius::Lg))
                .bg(theme.colors.warning_subtle)
                .text_size(theme.text_size(TextSize::Sm))
                .child(message_block(
                    text,
                    IconName::CircleAlert,
                    theme.colors.warning,
                    cx,
                ))
        });

        let quiz = self
            .state
            .read(cx)
            .selected_assignment()
            .is_some_and(|a| matches!(a.source, tata_core::workspace::Source::Quiz { .. }));
        let body = match &self.phase {
            Phase::Idle | Phase::Planning => {
                Caption::new("Comparing with Canvas…").into_any_element()
            }
            Phase::Failed(e, sent) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .p_4()
                        .rounded(theme.radius(Radius::Lg))
                        .bg(theme.colors.danger_subtle)
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(message_block(
                            e,
                            IconName::OctagonAlert,
                            theme.colors.danger,
                            cx,
                        )),
                )
                .child(if *sent {
                    label(
                        IconName::RefreshCw,
                        "The send stopped; check again to see what Canvas has now.",
                        cx,
                    )
                    .into_any_element()
                } else {
                    label(IconName::Shield, "Nothing was sent to Canvas.", cx).into_any_element()
                })
                .into_any_element(),
            Phase::Planned(report)
            | Phase::Armed(report)
            | Phase::Sending(report)
            | Phase::Sent(report) => report_view(report, &self.phase, &self.options, !quiz, cx),
        };
        if !quiz {
            return div()
                .flex()
                .flex_col()
                .gap_4()
                .child(toolbar)
                .children(notice)
                .child(body);
        }
        // A quiz: who sees grades, then its per-question scores, and the
        // total per student only on request.
        let visibility = match &self.phase {
            Phase::Planned(r) | Phase::Armed(r) | Phase::Sending(r) | Phase::Sent(r) => {
                Some(visibility_view(r, cx))
            }
            _ => None,
        };
        let open = self.totals_open;
        let disclosure = Button::new(
            "quiz-totals",
            if open {
                "Hide the total per student"
            } else {
                "Post one total per student instead…"
            },
        )
        .icon(if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .variant(ButtonVariant::Ghost)
        .on_click(cx.listener(|view, _, _, cx| {
            view.totals_open = !view.totals_open;
            cx.notify();
        }));
        div()
            .flex()
            .flex_col()
            .gap_4()
            .children(visibility)
            .child(self.quiz.clone())
            .child(div().flex().child(disclosure))
            .when(open, |d| d.child(toolbar).children(notice).child(body))
    }
}

/// A number or word with an icon and a caption.
fn fact(icon: IconName, caption: &'static str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            Icon::new(icon)
                .size(IconSize::Md)
                .color(theme.colors.fg_subtle),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(value),
                )
                .child(Caption::new(caption)),
        )
}

/// A bordered card.
fn card(cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
}

/// `(name, reason)` pairs grouped by reason, in first-seen order.
fn by_reason(items: &[(String, String)]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for (name, reason) in items {
        match groups.iter_mut().find(|(r, _)| r == reason) {
            Some((_, names)) => names.push(name.clone()),
            None => groups.push((reason.clone(), vec![name.clone()])),
        }
    }
    groups
}

/// How the send button reads, or why it cannot send.
fn send_label(changing: usize, missing: usize) -> String {
    match (changing, missing) {
        (0, m) => format!("mark {m} missing"),
        (g, 0) => format!("send {g} grade(s)"),
        (g, m) => format!("send {g} grade(s) and mark {m} missing"),
    }
}

/// Why there is nothing to send.
const fn nothing_label(report: &PublishReport) -> &'static str {
    if !report.grades.is_empty() {
        "Canvas already has every grade shown here."
    } else if report.hand_graded.is_empty() && report.placeholders.is_empty() {
        "No grades to send yet. Grade this assignment first."
    } else {
        "Every grade here was entered on Canvas and is kept."
    }
}

/// How a send went, for a TA who left the page meanwhile.
fn sent_toast(name: &str, result: &Result<PublishReport, String>) -> Toast {
    match result {
        Ok(report) => {
            let outcome = report.outcome.as_ref();
            let matched = outcome.is_some_and(|o| o.mismatches.is_empty());
            let toast = Toast::new(format!(
                "{name}: sent {} grade(s)",
                outcome.map_or(0, |o| o.posted)
            ));
            if matched {
                toast
                    .body("Read back from Canvas and matched.")
                    .severity(Severity::Success)
            } else {
                toast
                    .body("Canvas differs for some students. Open Publish to see them.")
                    .severity(Severity::Warning)
            }
        }
        Err(e) => Toast::new(format!("{name}: the send stopped"))
            .body(e.clone())
            .severity(Severity::Danger),
    }
}

fn report_view(
    report: &PublishReport,
    phase: &Phase,
    options: &PublishOptions,
    show_visibility: bool,
    cx: &Context<PublishView>,
) -> AnyElement {
    let theme = cx.theme();
    let changing: Vec<_> = report.grades.iter().filter(|g| g.changes).collect();
    let unchanged = report.grades.len() - changing.len();
    let mut column = div().flex().flex_col().gap_4();

    if let Some(outcome) = &report.outcome {
        let name = |id: &u64| {
            report
                .grades
                .iter()
                .find(|g| g.student_id == *id)
                .map_or_else(|| id.to_string(), |g| g.name.clone())
        };
        let summary = format!(
            "Sent {} grade(s), {} already matched, {} marked missing{}",
            outcome.posted,
            outcome.unchanged,
            outcome.marked_missing,
            if outcome.created_rubric {
                "; rubric created on Canvas"
            } else {
                ""
            }
        );
        column = column.child(if outcome.mismatches.is_empty() {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Badge::new("Canvas verified").tone(Tone::Success))
                .child(Caption::new(summary))
        } else {
            let failed: Vec<String> = outcome.failed.iter().map(name).collect();
            div()
                .p_4()
                .rounded(theme.radius(Radius::Lg))
                .bg(theme.colors.danger_subtle)
                .text_size(theme.text_size(TextSize::Sm))
                .flex()
                .flex_col()
                .gap_2()
                .child(Caption::new(summary))
                .child(message_block(
                    &format!(
                        "Canvas differs for {} after sending: {}. Check again to see what \
                         Canvas has now",
                        failed.join(", "),
                        outcome.mismatches.join("; ")
                    ),
                    IconName::OctagonAlert,
                    theme.colors.danger,
                    cx,
                ))
        });
    }

    if show_visibility {
        column = column.child(visibility_view(report, cx));
    }

    // Visibility blockers are shown above with the button that resolves them.
    let blockers: Vec<&String> = report
        .blockers
        .iter()
        .filter(|b| !b.ends_with("(--allow-unmuted)") && !b.ends_with("(--quiz-total)."))
        .collect();
    if report.outcome.is_none() && !blockers.is_empty() {
        let mut blocked = div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(theme.radius(Radius::Lg))
            .bg(theme.colors.danger_subtle)
            .text_size(theme.text_size(TextSize::Sm))
            .child(label(IconName::OctagonAlert, "Cannot send yet", cx));
        for blocker in blockers {
            blocked = blocked.child(message_block(
                blocker,
                IconName::Dot,
                theme.colors.danger,
                cx,
            ));
        }
        if report.rubric_mismatch.is_some() {
            blocked = blocked.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("publish-replace-rubric", "Replace the Canvas rubric")
                            .icon(IconName::RefreshCw)
                            .variant(ButtonVariant::Secondary)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.set_option(|o| o.replace_rubric = true, cx);
                            })),
                    )
                    .child(
                        Button::new("publish-scores-only", "Publish scores only")
                            .icon(IconName::ListChecks)
                            .variant(ButtonVariant::Ghost)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.set_option(|o| o.no_rubric = true, cx);
                            })),
                    ),
            );
        }
        column = column.child(blocked);
    }

    if !report.notes.is_empty() {
        let mut notes = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(theme.radius(Radius::Lg))
            .bg(theme.colors.info_subtle)
            .text_size(theme.text_size(TextSize::Sm));
        for note in &report.notes {
            notes = notes.child(message_block(note, IconName::Info, theme.colors.info, cx));
        }
        column = column.child(notes);
    }

    if report.outcome.is_none() {
        let missing = report.mark_missing.len();
        let nothing = changing.is_empty() && missing == 0;
        let blocked = !report.blockers.is_empty();
        let sending = matches!(phase, Phase::Sending(_));
        let action = match phase {
            Phase::Armed(_) => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    Button::new(
                        "publish-confirm",
                        format!("Confirm: {}", send_label(changing.len(), missing)),
                    )
                    .icon(IconName::Send)
                    .variant(ButtonVariant::Primary)
                    .on_click(cx.listener(|view, _, _, cx| view.send(cx))),
                )
                .child(
                    Button::new("publish-cancel", "Cancel")
                        .icon(IconName::X)
                        .variant(ButtonVariant::Ghost)
                        .on_click(cx.listener(|view, _, _, cx| view.arm(false, cx))),
                ),
            _ => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    Button::new(
                        "publish-arm",
                        if sending {
                            "Sending to Canvas…"
                        } else {
                            "Send to Canvas…"
                        },
                    )
                    .icon(IconName::Upload)
                    .variant(ButtonVariant::Secondary)
                    .disabled(nothing || blocked || sending)
                    .on_click(cx.listener(|view, _, _, cx| view.arm(true, cx))),
                )
                .when(nothing, |d| d.child(Caption::new(nothing_label(report))))
                .when(blocked && !nothing, |d| {
                    d.child(Caption::new("Resolve what is listed above first."))
                }),
        };
        column = column.child(action).child(
            div()
                .flex()
                .flex_wrap()
                .gap_6()
                .child(fact(
                    IconName::Shield,
                    "Dry run",
                    "nothing sent yet".into(),
                    cx,
                ))
                .child(fact(
                    IconName::ArrowDownUp,
                    "Will change on Canvas",
                    format!("{} of {}", changing.len(), report.grades.len()),
                    cx,
                ))
                .child(fact(
                    IconName::CircleCheck,
                    "Already match",
                    unchanged.to_string(),
                    cx,
                ))
                .child(fact(IconName::Ban, "Mark missing", missing.to_string(), cx))
                .when(!report.hand_graded.is_empty(), |d| {
                    d.child(fact(
                        IconName::User,
                        "Graded on Canvas, kept",
                        report.hand_graded.len().to_string(),
                        cx,
                    ))
                }),
        );
    }

    column = column.child(options_view(report, options, cx));

    let mut rubric = card(cx).child(label(
        IconName::ListChecks,
        match (
            report.no_rubric,
            report.existing_rubric,
            report.replaces_rubric,
        ) {
            (true, ..) => "Rubric: not used (scores only)".to_owned(),
            (false, _, Some(old)) => format!(
                "Rubric on Canvas: replaces #{old} on send · {} pts",
                report.points_possible
            ),
            (false, Some(id), None) if report.rubric_mismatch.is_some() => {
                format!("Rubric on Canvas: #{id} does not match")
            }
            (false, Some(id), None) => format!(
                "Rubric on Canvas: reuse #{id} · {} pts",
                report.points_possible
            ),
            (false, None, None) => match report.reuses_rubric {
                Some(id) => format!(
                    "Rubric on Canvas: attaches #{id}, which another assignment uses · {} pts",
                    report.points_possible
                ),
                None => format!(
                    "Rubric on Canvas: created on send · {} pts",
                    report.points_possible
                ),
            },
        },
        cx,
    ));
    if !report.no_rubric {
        for c in &report.criteria {
            let mut levels = div().flex().flex_wrap().gap_1();
            for (level, points) in &c.ratings {
                levels = levels.child(Badge::new(format!("{level} {points}")).tone(Tone::Neutral));
            }
            rubric = rubric.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x_3()
                    .gap_y_1()
                    .text_size(theme.text_size(TextSize::Sm))
                    .child(div().flex_1().min_w(px(200.)).child(c.name.clone()))
                    .child(Caption::new(format!("{} pts", c.points)))
                    .child(levels),
            );
        }
    }
    column = column.child(rubric);

    let row = |name: String, from: String, to: String| {
        div()
            .flex()
            .items_center()
            .gap_4()
            .px_4()
            .py_1p5()
            .border_b_1()
            .border_color(theme.colors.border)
            .text_size(theme.text_size(TextSize::Sm))
            .child(
                Icon::new(IconName::User)
                    .size(IconSize::Sm)
                    .color(theme.colors.fg_subtle),
            )
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(div().text_color(theme.colors.fg_muted).child(from))
            .child(Icon::new(IconName::ArrowRight).size(IconSize::Sm))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(to))
    };
    let list = || {
        div()
            .flex()
            .flex_col()
            .rounded(theme.radius(Radius::Lg))
            .border_1()
            .border_color(theme.colors.border)
    };
    if !changing.is_empty() {
        let mut rows = list();
        for g in &changing {
            let from = g.current.map_or_else(|| "—".to_owned(), |c| c.to_string());
            let same = g.current.is_some_and(|c| (c - g.score).abs() < 1e-9);
            rows = rows.child(row(
                g.name.clone(),
                from,
                if same {
                    format!("{} (feedback or rubric)", g.score)
                } else {
                    g.score.to_string()
                },
            ));
        }
        column = column
            .child(label(IconName::ArrowDownUp, "Grades that change", cx))
            .child(rows);
    }
    if !report.hand_graded.is_empty() {
        let mut rows = list();
        for h in &report.hand_graded {
            rows = rows.child(row(
                h.name.clone(),
                format!("Canvas {}", h.canvas),
                format!("TATA {}", h.planned),
            ));
        }
        column = column
            .child(label(
                IconName::User,
                if options.overwrite {
                    "Graded on Canvas by hand (replaced on send)"
                } else {
                    "Graded on Canvas by hand, kept (turn on “Replace grades entered on Canvas” \
                     to send TATA's)"
                },
                cx,
            ))
            .child(rows);
    }
    if !report.placeholders.is_empty() {
        let mut rows = list();
        for p in &report.placeholders {
            rows = rows.child(row(
                p.name.clone(),
                format!("Canvas {}", p.canvas),
                format!("TATA {}", p.planned),
            ));
        }
        column = column
            .child(label(
                IconName::OctagonAlert,
                "Canvas score for an ungraded submission, kept (turn on “Replace grades entered \
                 on Canvas” to send TATA's)",
                cx,
            ))
            .child(rows);
    }
    let names = |icon, title: String, items: Vec<String>, tone| {
        let mut chips = div().flex().flex_wrap().gap_1();
        for item in items {
            chips = chips.child(tag(icon, item, tone, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label(icon, title, cx))
            .child(chips)
    };
    if !report.ungraded_submitters.is_empty() {
        column = column.child(names(
            IconName::OctagonAlert,
            format!(
                "Submitted on Canvas, no local grade: fetch and grade before sending ({})",
                report.ungraded_submitters.len()
            ),
            report
                .ungraded_submitters
                .iter()
                .map(|s| s.name.clone())
                .collect(),
            Tone::Warning,
        ));
    }
    if !report.mark_missing.is_empty() {
        column = column.child(names(
            IconName::Ban,
            format!("Marked missing ({})", report.mark_missing.len()),
            report.mark_missing.clone(),
            Tone::Neutral,
        ));
    }
    for (reason, who) in by_reason(&report.not_marked) {
        column = column.child(names(
            IconName::Clock,
            format!("Not marked missing: {reason} ({})", who.len()),
            who,
            Tone::Neutral,
        ));
    }
    for (reason, who) in by_reason(&report.skipped) {
        column = column.child(names(
            IconName::SkipForward,
            format!("Skipped: {reason} ({})", who.len()),
            who,
            Tone::Warning,
        ));
    }
    if report.already_graded > 0 {
        column = column.child(label(
            IconName::SkipForward,
            format!(
                "{} already graded on Canvas, left alone",
                report.already_graded
            ),
            cx,
        ));
    }
    if !report.late_deductions.is_empty() {
        column = column.child(names(
            IconName::Clock,
            "Late deductions on Canvas, kept".to_owned(),
            report.late_deductions.clone(),
            Tone::Neutral,
        ));
    }
    column.into_any_element()
}

/// Whether students can see this assignment's grades, with the change that
/// keeps them from seeing grades before review, or releases them after.
fn visibility_view(report: &PublishReport, cx: &Context<PublishView>) -> impl IntoElement {
    let theme = cx.theme();
    let access = |id: &'static str, text: &'static str, icon, access: GradeAccess| {
        Button::new(id, text)
            .icon(icon)
            .variant(ButtonVariant::Outline)
            .size(ControlSize::Sm)
            .on_click(cx.listener(move |view, _, _, cx| view.grade_access(access, cx)))
    };
    let sent = report.outcome.as_ref().filter(|_| !report.dry_run);
    let (text, icon, color, bg, button) = if !report.grades_hidden {
        (
            "Grades post automatically: students would see them the moment they are sent."
                .to_owned(),
            IconName::Eye,
            theme.colors.danger,
            theme.colors.danger_subtle,
            Some(access(
                "hold-grades",
                "Hold grades until I release them",
                IconName::EyeOff,
                GradeAccess::Hold,
            )),
        )
    } else if report.changes_visible > 0 {
        (
            format!(
                "{} student(s) can already see their grade, so a change shows at once.",
                report.changes_visible
            ),
            IconName::Eye,
            theme.colors.warning,
            theme.colors.warning_subtle,
            Some(access(
                "hide-grades",
                "Hide grades from students",
                IconName::EyeOff,
                GradeAccess::Hide,
            )),
        )
    } else {
        let waiting = sent.map_or(report.held, |o| o.hidden.max(report.held));
        (
            if waiting > 0 {
                format!(
                    "Held: {waiting} grade(s) on Canvas wait for you. Release them once you \
                     have reviewed them."
                )
            } else {
                "Held: students see grades only after you release them.".to_owned()
            },
            IconName::EyeOff,
            theme.colors.success,
            theme.colors.success_subtle,
            (waiting > 0).then(|| {
                access(
                    "release-grades",
                    "Release grades to students",
                    IconName::Eye,
                    GradeAccess::Release,
                )
            }),
        )
    };
    let mut block = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .bg(bg)
        .text_size(theme.text_size(TextSize::Sm))
        .child(message_block(&text, icon, color, cx));
    if let Some(o) = sent {
        block = block.child(Caption::new(format!(
            "{} sent · {} held · {} visible to students",
            o.posted,
            o.hidden,
            o.visible_ids.len()
        )));
    }
    block.children(button.map(|b| div().flex().child(b)))
}

/// The publishing choices, each re-planning when changed.
fn options_view(
    report: &PublishReport,
    options: &PublishOptions,
    cx: &Context<PublishView>,
) -> impl IntoElement {
    let this = cx.entity().downgrade();
    let switch =
        |id: &'static str, text: &'static str, on: bool, set: fn(&mut PublishOptions, bool)| {
            let this = this.clone();
            Switch::new(id, on)
                .label(text)
                .on_change(move |value, _, cx| {
                    let _ = this.update(cx, |view: &mut PublishView, cx| {
                        view.set_option(|o| set(o, value), cx);
                    });
                })
        };
    let help = |text: &'static str| div().pl_10().child(Caption::new(text));
    let mut card = card(cx)
        .child(label(IconName::Settings, "Options", cx))
        .child(switch(
            "publish-opt-missing",
            "Mark students missing after their due date",
            !options.no_mark_missing,
            |o, on| o.no_mark_missing = !on,
        ))
        .child(help(
            "Canvas's missing-work policy then applies to them. Students not due yet are left \
             alone.",
        ))
        .child(switch(
            "publish-opt-ungraded",
            "Only students Canvas has not graded",
            options.ungraded_only,
            |o, on| o.ungraded_only = on,
        ))
        .child(switch(
            "publish-opt-scores",
            "Scores only, without a rubric on Canvas",
            options.no_rubric,
            |o, on| {
                o.no_rubric = on;
                if on {
                    o.replace_rubric = false;
                }
            },
        ));
    if report.quiz || options.quiz_total {
        card = card
            .child(switch(
                "publish-opt-quiz-total",
                "Post totals to this quiz anyway",
                options.quiz_total,
                |o, on| o.quiz_total = on,
            ))
            .child(help(
                "Canvas scores a quiz from its questions: grading a question there later replaces \
                 the total sent from here. Export writes quiz-questions.csv with each question's \
                 points and comment to enter instead.",
            ));
    }
    if report.rubric_mismatch.is_some() || options.replace_rubric {
        card = card
            .child(switch(
                "publish-opt-replace",
                "Replace the Canvas rubric with this one",
                options.replace_rubric,
                |o, on| {
                    o.replace_rubric = on;
                    if on {
                        o.no_rubric = false;
                    }
                },
            ))
            .child(help(
                "The old rubric stays in the course; only this assignment changes.",
            ));
    }
    if !report.grades_hidden || options.allow_unmuted {
        card = card
            .child(switch(
                "publish-opt-unmuted",
                "Send even though students will see the grades immediately",
                options.allow_unmuted,
                |o, on| o.allow_unmuted = on,
            ))
            .child(help(
                "Leave this off: hold or hide grades above, then check again.",
            ));
    }
    if !report.hand_graded.is_empty() || !report.placeholders.is_empty() || options.overwrite {
        card = card
            .child(switch(
                "publish-opt-overwrite",
                "Replace grades entered on Canvas by hand",
                options.overwrite,
                |o, on| o.overwrite = on,
            ))
            .child(help("Off keeps what someone graded in SpeedGrader."));
    }
    card
}

#[cfg(test)]
mod tests {
    use super::{by_reason, send_label};

    #[test]
    fn reasons_group_names_in_order() {
        let items = [
            ("Ada".to_owned(), "not due yet".to_owned()),
            ("Alan".to_owned(), "no due date".to_owned()),
            ("Grace".to_owned(), "not due yet".to_owned()),
        ];
        assert_eq!(
            by_reason(&items),
            [
                (
                    "not due yet".to_owned(),
                    vec!["Ada".to_owned(), "Grace".to_owned()]
                ),
                ("no due date".to_owned(), vec!["Alan".to_owned()]),
            ]
        );
    }

    #[test]
    fn the_send_button_says_what_it_does() {
        assert_eq!(send_label(3, 0), "send 3 grade(s)");
        assert_eq!(send_label(0, 2), "mark 2 missing");
        assert_eq!(send_label(1, 1), "send 1 grade(s) and mark 1 missing");
    }
}
