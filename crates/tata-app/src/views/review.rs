//! Reviewing one student's grade: their submission on the left, each
//! criterion on the right with a one-click rating override.

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    feedback::EmptyState,
    layout::resize_handle,
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use ely_documents::MarkdownRenderer;
use gpui_kit::{
    App, AppContext as _, Axis, Context, EmptyView, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder,
};
use tata_core::workspace::Assignment;
use tata_service::{AssignmentKey, GradeView};

use crate::{state::AppState, views::layout::Width};

/// Everything shown for one student, loaded when the selection changes.
struct Loaded {
    key: (u64, u64, u64),
    name: String,
    markdown: SharedString,
    /// The grade as the service reports it (same view as CLI and MCP).
    grade: Option<GradeView>,
    /// Students in review order, for previous/next.
    order: Vec<u64>,
}

/// Dragging the edge between the submission and the grading panel.
struct PanelDrag;

pub struct ReviewView {
    state: Entity<AppState>,
    loaded: Option<Loaded>,
}

impl ReviewView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            loaded: None,
        }
    }

    fn ensure_loaded(&mut self, cx: &App) {
        let state = self.state.read(cx);
        let (Some(student_id), Some(assignment)) = (state.reviewing, state.selected_assignment())
        else {
            self.loaded = None;
            return;
        };
        let key = (assignment.id, student_id, state.revision);
        if self.loaded.as_ref().is_some_and(|l| l.key == key) {
            return;
        }
        self.loaded = load(state, assignment, student_id, key);
    }
}

fn load(
    state: &AppState,
    assignment: &Assignment,
    student_id: u64,
    key: (u64, u64, u64),
) -> Option<Loaded> {
    let pipeline = state.pipeline.as_ref()?;
    let store = &pipeline.store;
    let roster = store.students(assignment.course_id).ok()?;
    let submitted: Vec<u64> = store
        .submissions(assignment.id)
        .ok()?
        .into_iter()
        .filter(|s| s.submitted_at.is_some())
        .map(|s| s.student_id)
        .collect();
    let mut order: Vec<_> = roster
        .iter()
        .filter(|s| submitted.contains(&s.id))
        .collect();
    order.sort_by(|a, b| a.display_name().cmp(b.display_name()));
    let name = roster
        .iter()
        .find(|s| s.id == student_id)
        .map_or_else(|| student_id.to_string(), |s| s.display_name().to_owned());
    let markdown =
        std::fs::read_to_string(assignment.processed_dir().join(format!("{student_id}.md")))
            .unwrap_or_else(|_| {
                "*This submission has not been converted yet. Run Convert first.*".to_owned()
            });
    let grade = state.service.as_ref().and_then(|service| {
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        service.grade(key, student_id).ok()
    });
    Some(Loaded {
        key,
        name,
        markdown: markdown.into(),
        grade,
        order: order.iter().map(|s| s.id).collect(),
    })
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = Width::of(window);
        self.ensure_loaded(cx);
        let Some(loaded) = &self.loaded else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let student_id = loaded.key.1;
        let position = loaded.order.iter().position(|id| *id == student_id);
        let neighbor = |delta: isize| {
            position
                .and_then(|p| p.checked_add_signed(delta))
                .and_then(|p| loaded.order.get(p).copied())
        };

        let nav = |id: &'static str, label: &'static str, icon, target: Option<u64>| {
            let state = self.state.clone();
            Button::new(id, label)
                .icon(icon)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .disabled(target.is_none())
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.review(target, cx));
                })
        };
        let back = {
            let state = self.state.clone();
            Button::new("review-back", "All students")
                .icon(IconName::ArrowLeft)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.review(None, cx)))
        };
        let total = loaded.grade.as_ref().map_or_else(
            || "not graded".to_owned(),
            |g| format!("{:.1} / {:.1}", g.total, g.max),
        );

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .px_6()
            .py_3()
            .border_b_1()
            .border_color(theme.colors.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(back)
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(loaded.name.clone()),
                    )
                    .child(Badge::new(total).tone(Tone::Accent)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(nav(
                        "review-prev",
                        "Previous",
                        IconName::ChevronLeft,
                        neighbor(-1),
                    ))
                    .when_some(position, |row, p| {
                        row.child(Caption::new(format!("{} of {}", p + 1, loaded.order.len())))
                    })
                    .child(nav(
                        "review-next",
                        "Next",
                        IconName::ChevronRight,
                        neighbor(1),
                    )),
            );

        let stacked = width == Width::Compact;
        let panel_width = self.state.read(cx).panel_width;
        let (resize, save) = (self.state.clone(), self.state.clone());
        let submission = div()
            .id("review-submission")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .when(!stacked, gpui_kit::Styled::h_full)
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .child(
                MarkdownRenderer::new("submission", loaded.markdown.clone())
                    .text_size(TextSize::Sm),
            );

        let criteria = div()
            .id("review-criteria")
            .map(|d| match width {
                // One column: the criteria share the height with the text.
                Width::Compact => d.w_full().flex_1().min_h_0().border_t_1(),
                Width::Medium | Width::Wide => d.w(gpui_kit::px(panel_width)).flex_none().h_full(),
            })
            .overflow_y_scroll()
            .border_color(theme.colors.border)
            .bg(theme.colors.surface)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(criteria_panel(&self.state, loaded, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("review-body")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(stacked, gpui_kit::Styled::flex_col)
                    .child(submission)
                    .when(!stacked, |row| {
                        row.child(
                            resize_handle("panel-edge", Axis::Horizontal, cx)
                                .on_drag(PanelDrag, |_, _, _, cx| cx.new(|_| EmptyView)),
                        )
                    })
                    .child(criteria)
                    .on_drag_move::<PanelDrag>(move |event, _, cx| {
                        let bounds = event.bounds;
                        // The submission keeps at least 320 px.
                        let width = f32::from(bounds.right() - event.event.position.x)
                            .min(f32::from(bounds.size.width) - 320.0);
                        resize.update(cx, |s, cx| s.set_widths(None, Some(width), false, cx));
                    })
                    .on_drop::<PanelDrag>(move |_, _, cx| {
                        save.update(cx, |s, cx| s.set_widths(None, None, true, cx));
                    }),
            )
            .into_any_element()
    }
}

fn criteria_panel(state: &Entity<AppState>, loaded: &Loaded, cx: &App) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let Some(grade) = &loaded.grade else {
        return EmptyState::new("not-graded", IconName::Hourglass, "Not graded yet")
            .body("Run Grade for this assignment, then come back to review.")
            .into_any_element();
    };
    let student_id = loaded.key.1;
    let mut column = div().flex().flex_col().gap_3();
    for c in &grade.criteria {
        let mut levels = div().flex().flex_wrap().gap_1();
        for level in &c.levels {
            let chosen = level.eq_ignore_ascii_case(&c.rating);
            let state = state.clone();
            let criterion = c.criterion.clone();
            // Clicking the model's own rating restores it.
            let value = (!level.eq_ignore_ascii_case(&c.model_rating)).then(|| level.clone());
            levels = levels.child(
                Button::new(
                    SharedString::from(format!("rate-{}-{level}", c.criterion)),
                    level.clone(),
                )
                .size(ControlSize::Sm)
                .variant(if chosen {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .on_click(move |_, _, cx| {
                    let value = value.clone();
                    state.update(cx, |s, cx| s.set_rating(student_id, &criterion, value, cx));
                }),
            );
        }
        let points_tone = if c.points >= c.max_points {
            Tone::Success
        } else if c.points <= 0.0 {
            Tone::Danger
        } else {
            Tone::Warning
        };
        let edited_via = c.edit.as_ref().map(|e| {
            let source = tata_core::store::Source::parse(&e.source);
            format!("edited via {}", source.label())
        });
        column = column.child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(theme.radius(Radius::Lg))
                .border_1()
                .border_color(if edited_via.is_some() {
                    theme.colors.accent
                } else {
                    theme.colors.border
                })
                .bg(theme.colors.bg)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(theme.text_size(TextSize::Sm))
                                .child(c.name.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .when_some(edited_via, |d, label| {
                                    d.child(Badge::new(label).tone(Tone::Accent))
                                })
                                .child(
                                    Badge::new(format!(
                                        "{:.1} / {}",
                                        c.points,
                                        tata_core::rubric::fmt_pts(c.max_points)
                                    ))
                                    .tone(points_tone),
                                ),
                        ),
                )
                .child(levels)
                .when_some(
                    c.feedback.clone().filter(|f| !f.trim().is_empty()),
                    |d, f| d.child(div().text_size(theme.text_size(TextSize::Sm)).child(f)),
                )
                .when_some(c.model_reasoning.clone(), |d, r| {
                    d.child(
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(theme.colors.fg_subtle)
                            .child(r),
                    )
                }),
        );
    }
    column.into_any_element()
}
