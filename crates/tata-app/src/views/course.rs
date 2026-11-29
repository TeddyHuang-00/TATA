//! A course's overview: who overlaps unusually across its assignments.

use ely_core::{
    buttons::IconButton,
    data_display::{Badge, Tone},
    feedback::EmptyState,
    layout::Page,
    primitives::IconName,
    theme::{ActiveTheme, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};
use tata_service::{CourseSimilarity, RepeatPair};

use crate::{
    state::{AppState, RenameTarget},
    views::{
        settings_form::{Level, Part, SettingsForm},
        shell::short_course_name,
    },
};

pub struct CourseView {
    state: Entity<AppState>,
    loaded: Option<((u64, u64), Result<CourseSimilarity, String>)>,
    /// The course's settings (overrides of the workspace defaults).
    settings: Entity<SettingsForm>,
}

impl CourseView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let settings =
            cx.new(|cx| SettingsForm::new(state.clone(), Level::Workspace, Part::Both, cx));
        Self {
            state,
            loaded: None,
            settings,
        }
    }
}

impl Render for CourseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.state.read(cx);
        let (Some(course_id), Some(service)) = (s.course_page, s.service.as_ref()) else {
            return div().into_any_element();
        };
        let key = (course_id, s.revision);
        if self.loaded.as_ref().is_none_or(|(k, _)| *k != key) {
            let result = service
                .course_similarity(course_id)
                .map_err(|e| e.to_string());
            self.loaded = Some((key, result));
        }
        let title = s
            .courses
            .iter()
            .find(|c| c.course.id == course_id)
            .map_or_else(
                || course_id.to_string(),
                |c| short_course_name(&c.course.name),
            );
        let body = match self.loaded.as_ref().map(|(_, r)| r) {
            Some(Ok(report)) => report_view(&self.state, report, cx).into_any_element(),
            Some(Err(e)) => Caption::new(e.clone()).into_any_element(),
            None => div().into_any_element(),
        };
        self.settings
            .update(cx, |form, cx| form.set_level(Level::Course(course_id), cx));
        let theme = cx.theme();
        let heading = |text: &'static str| {
            div()
                .pt_2()
                .text_size(theme.text_size(TextSize::Lg))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        div()
            .id("course-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                Page::new(title)
                    .subtitle("Overlap across assignments, and settings for the whole course")
                    .action({
                        let state = self.state.clone();
                        IconButton::new("rename-course", IconName::Pencil)
                            .tooltip("Rename (F2)")
                            .on_click(move |_, _, cx| {
                                state.update(cx, |s, cx| {
                                    s.start_rename(Some(RenameTarget::Course(course_id)), cx);
                                });
                            })
                    })
                    .child(heading("Academic integrity"))
                    .child(body)
                    .child(heading("Course settings"))
                    .child(self.settings.clone()),
            )
            .into_any_element()
    }
}

fn report_view(state: &Entity<AppState>, report: &CourseSimilarity, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    if report.assignments.len() < 2 {
        return div().child(
            EmptyState::new("few-checked", IconName::Search, "Check more assignments").body(
                format!(
                    "Repeat overlap needs similarity results from at least two assignments \
                     ({} checked so far). Open an assignment's Similarity tab and press Check.",
                    report.assignments.len()
                ),
            ),
        );
    }
    let flagged = report.pairs.iter().filter(|p| p.flagged).count();
    let mut list = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border);
    for pair in &report.pairs {
        list = list.child(pair_row(state, report.course_id, pair, cx));
    }
    div()
        .flex()
        .flex_col()
        .gap_4()
        .child(Caption::new(format!(
            "{} checked assignments. {flagged} pair(s) overlap more than chance explains, \
             at a 1 % false-discovery rate. Click a percentage to compare that assignment.",
            report.assignments.len()
        )))
        .child(list)
}

fn pair_row(
    state: &Entity<AppState>,
    course_id: u64,
    pair: &RepeatPair,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let mut chips = div().flex().flex_wrap().gap_1();
    for e in &pair.evidence {
        let state = state.clone();
        let (a, b, assignment) = (pair.student_a, pair.student_b, e.assignment_id);
        let tone = if e.similarity >= 50.0 {
            Tone::Danger
        } else if e.similarity >= 25.0 {
            Tone::Warning
        } else {
            Tone::Neutral
        };
        chips = chips.child(
            div()
                .id(SharedString::from(format!("ev-{a}-{b}-{assignment}")))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.open_pair(course_id, assignment, (a, b), cx));
                })
                .child(Badge::new(format!("{:.0} %", e.similarity)).tone(tone)),
        );
    }
    div()
        .flex()
        .items_center()
        .gap_4()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.colors.border)
        .when(pair.flagged, |d| d.bg(theme.colors.danger_subtle))
        .child(
            div()
                .w(gpui_kit::px(90.))
                .text_size(theme.text_size(TextSize::Xs))
                .text_color(theme.colors.fg_muted)
                .child(format!("z {:.1}", pair.combined_z)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(theme.text_size(TextSize::Sm))
                .child(format!("{}  ↔  {}", pair.name_a, pair.name_b)),
        )
        .child(chips)
}
