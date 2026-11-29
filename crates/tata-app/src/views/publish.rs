//! The publish tab: a dry run of sending grades to Canvas, and a two-step
//! confirmation to actually send them.

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    primitives::IconName,
    theme::{ActiveTheme, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, Styled, Window, div,
    prelude::FluentBuilder,
};
use tata_service::{AssignmentKey, PublishReport};

use crate::state::{AppState, run_io};

enum Phase {
    Idle,
    Planning,
    Planned(Box<PublishReport>),
    /// The send button was clicked once; the next click sends.
    Armed(Box<PublishReport>),
    Sending,
    Sent(Box<PublishReport>),
    Failed(String),
}

pub struct PublishView {
    state: Entity<AppState>,
    phase: Phase,
    planned_for: Option<(u64, u64)>,
}

impl PublishView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            phase: Phase::Idle,
            planned_for: None,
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

    /// Runs the dry run (reads Canvas only).
    fn plan(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        self.phase = Phase::Planning;
        self.planned_for = Some((key.course_id, key.assignment_id));
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .publish_grades(key, false)
                    .await
                    .map_err(|e| e.to_string())
            },
            |view: &mut Self, result, cx| {
                view.phase = match result {
                    Ok(report) => Phase::Planned(Box::new(report)),
                    Err(e) => Phase::Failed(e),
                };
                cx.notify();
            },
        );
    }

    /// Sends the grades — only reachable from the armed state.
    fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        self.phase = Phase::Sending;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .publish_grades(key, true)
                    .await
                    .map_err(|e| e.to_string())
            },
            |view: &mut Self, result, cx| {
                view.phase = match result {
                    Ok(report) => Phase::Sent(Box::new(report)),
                    Err(e) => Phase::Failed(e),
                };
                cx.notify();
            },
        );
    }
}

impl Render for PublishView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.state.read(cx).selected;
        if selected != self.planned_for {
            self.plan(cx);
        }
        let theme = cx.theme();
        let refresh = Button::new("publish-refresh", "Check again")
            .icon(IconName::RefreshCw)
            .variant(ButtonVariant::Ghost)
            .on_click(cx.listener(|view, _, _, cx| view.plan(cx)));
        let body = match &self.phase {
            Phase::Idle | Phase::Planning => {
                Caption::new("Comparing with Canvas…").into_any_element()
            }
            Phase::Sending => Caption::new("Sending grades to Canvas…").into_any_element(),
            Phase::Failed(e) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .p_4()
                        .rounded(theme.radius(Radius::Lg))
                        .bg(theme.colors.danger_subtle)
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(e.clone()),
                )
                .child(Caption::new("Nothing was sent to Canvas."))
                .into_any_element(),
            Phase::Planned(report) | Phase::Armed(report) | Phase::Sent(report) => {
                let armed = matches!(self.phase, Phase::Armed(_));
                let sent = matches!(self.phase, Phase::Sent(_));
                report_view(report, armed, sent, cx)
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(div().flex().child(refresh))
            .child(body)
    }
}

fn report_view(
    report: &PublishReport,
    armed: bool,
    sent: bool,
    cx: &mut Context<PublishView>,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let changing: Vec<_> = report.grades.iter().filter(|g| g.changes).collect();
    let mut column = div().flex().flex_col().gap_4();

    if let Some(outcome) = &report.outcome {
        column = column.child(if outcome.mismatches.is_empty() {
            Badge::new(format!("Sent {} grade(s); Canvas verified", outcome.posted))
                .tone(Tone::Success)
        } else {
            Badge::new(format!(
                "{} row(s) differ on Canvas after sending",
                outcome.mismatches.len()
            ))
            .tone(Tone::Danger)
        });
    } else {
        let send_button = if armed {
            Button::new(
                "publish-confirm",
                format!("Confirm: send {} grade(s) to Canvas", report.grades.len()),
            )
            .icon(IconName::Send)
            .variant(ButtonVariant::Primary)
            .on_click(cx.listener(|view, _, _, cx| view.send(cx)))
        } else {
            Button::new("publish-arm", "Send to Canvas…")
                .icon(IconName::Upload)
                .variant(ButtonVariant::Secondary)
                .disabled(report.grades.is_empty() || sent)
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Phase::Planned(r) = std::mem::replace(&mut view.phase, Phase::Idle) {
                        view.phase = Phase::Armed(r);
                    }
                    cx.notify();
                }))
        };
        column = column.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(send_button)
                .child(Caption::new(format!(
                    "Dry run — nothing has been sent. {} of {} grade(s) differ from Canvas.",
                    changing.len(),
                    report.grades.len()
                ))),
        );
    }

    let mut rubric = div().flex().flex_col().gap_1().child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(theme.text_size(TextSize::Sm))
            .child(match report.existing_rubric {
                Some(id) => format!(
                    "Rubric on Canvas: reuse #{id} ({} pts)",
                    report.points_possible
                ),
                None => format!(
                    "Rubric on Canvas: will be created ({} pts)",
                    report.points_possible
                ),
            }),
    );
    for c in &report.criteria {
        let levels: Vec<String> = c.ratings.iter().map(|(l, p)| format!("{l} {p}")).collect();
        rubric = rubric.child(Caption::new(format!(
            "{} — {} pts: {}",
            c.name,
            c.points,
            levels.join(" · ")
        )));
    }
    column = column.child(rubric);

    let mut changes = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border);
    for g in &changing {
        changes = changes.child(
            div()
                .flex()
                .gap_4()
                .px_4()
                .py_1()
                .border_b_1()
                .border_color(theme.colors.border)
                .text_size(theme.text_size(TextSize::Sm))
                .child(div().flex_1().child(g.name.clone()))
                .child(format!(
                    "{} → {}",
                    g.current.map_or_else(|| "—".to_owned(), |c| c.to_string()),
                    g.score
                )),
        );
    }
    column = column
        .when(!changing.is_empty(), |c| c.child(changes))
        .when(!report.mark_missing.is_empty(), |c| {
            c.child(Caption::new(format!(
                "Will mark missing: {}",
                report.mark_missing.join(", ")
            )))
        })
        .when(!report.skipped.is_empty(), |c| {
            c.child(Caption::new(format!(
                "Skipped: {}",
                report
                    .skipped
                    .iter()
                    .map(|(who, why)| format!("{who} ({why})"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        })
        .when(!report.late_deductions.is_empty(), |c| {
            c.child(Caption::new(format!(
                "Existing late deductions kept: {}",
                report.late_deductions.join(", ")
            )))
        });
    column.into_any_element()
}
