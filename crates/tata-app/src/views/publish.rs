//! The publish tab: a dry run of sending grades to Canvas, and a two-step
//! confirmation to actually send them.

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, Context, Entity, FontWeight, IntoElement, ParentElement, Render, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use tata_service::{AssignmentKey, PublishOptions, PublishReport};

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
                    .publish_grades(key, PublishOptions::default())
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
        let Phase::Armed(reviewed) = &self.phase else {
            return;
        };
        let plan_id = Some(reviewed.plan_id.clone());
        self.phase = Phase::Sending;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .publish_grades(
                        key,
                        PublishOptions {
                            confirm: true,
                            plan_id,
                            ..PublishOptions::default()
                        },
                    )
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
                        .child(message_block(
                            e,
                            IconName::OctagonAlert,
                            theme.colors.danger,
                            cx,
                        )),
                )
                .child(label(IconName::Shield, "Nothing was sent to Canvas.", cx))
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

fn report_view(
    report: &PublishReport,
    armed: bool,
    sent: bool,
    cx: &Context<PublishView>,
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
        let cancel = armed.then(|| {
            Button::new("publish-cancel", "Cancel")
                .icon(IconName::X)
                .variant(ButtonVariant::Ghost)
                .on_click(cx.listener(|view, _, _, cx| {
                    if let Phase::Armed(r) = std::mem::replace(&mut view.phase, Phase::Idle) {
                        view.phase = Phase::Planned(r);
                    }
                    cx.notify();
                }))
        });
        column = column
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(send_button)
                    .children(cancel),
            )
            .child(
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
                        "Differ from Canvas",
                        format!("{} of {}", changing.len(), report.grades.len()),
                        cx,
                    ))
                    .child(fact(
                        IconName::Ban,
                        "Marked missing",
                        report.mark_missing.len().to_string(),
                        cx,
                    )),
            );
    }

    let mut rubric = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(label(
            IconName::ListChecks,
            match (report.no_rubric, report.existing_rubric) {
                (true, _) => "Rubric: not used (scores only)".to_owned(),
                (false, Some(id)) => format!(
                    "Rubric on Canvas: reuse #{id} · {} pts",
                    report.points_possible
                ),
                (false, None) => format!(
                    "Rubric on Canvas: created on send · {} pts",
                    report.points_possible
                ),
            },
            cx,
        ));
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
                .child(div().flex_1().min_w_0().truncate().child(g.name.clone()))
                .child(
                    div()
                        .text_color(theme.colors.fg_muted)
                        .child(g.current.map_or_else(|| "—".to_owned(), |c| c.to_string())),
                )
                .child(Icon::new(IconName::ArrowRight).size(IconSize::Sm))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(g.score.to_string()),
                ),
        );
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
    column = column
        .when(!changing.is_empty(), |c| {
            c.child(label(IconName::ArrowDownUp, "Grades that change", cx))
                .child(changes)
        })
        .when(!report.mark_missing.is_empty(), |c| {
            c.child(names(
                IconName::Ban,
                format!("Marked missing ({})", report.mark_missing.len()),
                report.mark_missing.clone(),
                Tone::Neutral,
            ))
        })
        .when(!report.skipped.is_empty(), |c| {
            c.child(names(
                IconName::SkipForward,
                format!("Skipped ({})", report.skipped.len()),
                report
                    .skipped
                    .iter()
                    .map(|(who, why)| format!("{who}: {why}"))
                    .collect(),
                Tone::Warning,
            ))
        })
        .when(!report.late_deductions.is_empty(), |c| {
            c.child(names(
                IconName::Clock,
                "Late deductions on Canvas, kept".to_owned(),
                report.late_deductions.clone(),
                Tone::Neutral,
            ))
        });
    column.into_any_element()
}
