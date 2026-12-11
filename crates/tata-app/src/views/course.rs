//! A course's page: how far its assignments have come, and who overlaps
//! unusually across them.

use std::collections::BTreeSet;

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton},
    data_display::Tone,
    feedback::EmptyState,
    motion::ProgressBar,
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use tata_service::{
    AssignmentProgress, CourseProgress, CourseSimilarity, RepeatEvidence, RepeatPair,
};

use crate::{
    state::{AppState, CourseTab, RenameTarget},
    views::{
        settings_form::{Level, Part, SettingsForm},
        shell::short_course_name,
        widgets::{Page, Pressable, label, tag},
    },
};

pub struct CourseView {
    state: Entity<AppState>,
    loaded: Option<((u64, u64), Result<CourseSimilarity, String>)>,
    /// Course and state revision `progress` was read at.
    progress: Option<((u64, u64), Result<CourseProgress, String>)>,
    /// The course's settings (overrides of the workspace defaults).
    settings: Entity<SettingsForm>,
    /// Rows showing all their assignments (pair, or student with `u64::MAX`).
    open: BTreeSet<(u64, u64)>,
    /// How many pairs are listed.
    limit: usize,
    scroll: gpui_kit::ScrollHandle,
    /// Course and tab at the last render, to start a new one at the top.
    shown: Option<(u64, CourseTab)>,
}

/// Pairs listed at first, and added per "Show more".
const PAGE: usize = 30;
/// Chips a folded row shows at most (the unusual ones, at least three).
const FOLDED_CHIPS: usize = 8;

impl CourseView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let settings =
            cx.new(|cx| SettingsForm::new(state.clone(), Level::Workspace, Part::Both, cx));
        Self {
            state,
            loaded: None,
            progress: None,
            settings,
            open: BTreeSet::new(),
            limit: PAGE,
            scroll: gpui_kit::ScrollHandle::new(),
            shown: None,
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
        if self
            .loaded
            .as_ref()
            .is_some_and(|((c, _), _)| *c != course_id)
        {
            self.open.clear();
            self.limit = PAGE;
        }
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
        let tab = s.course_tab;
        if tab == CourseTab::Assignments && self.progress.as_ref().is_none_or(|(k, _)| *k != key) {
            let result = service
                .course_progress(course_id)
                .map_err(|e| e.to_string());
            self.progress = Some((key, result));
        }
        let body = match self.loaded.as_ref().map(|(_, r)| r) {
            Some(Ok(report)) => report_view(self, report, cx).into_any_element(),
            Some(Err(e)) => Caption::new(e.clone()).into_any_element(),
            None => div().into_any_element(),
        };
        self.settings
            .update(cx, |form, cx| form.set_level(Level::Course(course_id), cx));
        if self.shown != Some((course_id, tab)) {
            self.shown = Some((course_id, tab));
            self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        }
        div()
            .id("course-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .child(
                Page::new(title)
                    .subtitle(match tab {
                        CourseTab::Assignments => "How far each assignment has come",
                        CourseTab::Integrity => {
                            "Overlap that repeats across the course's assignments"
                        }
                        CourseTab::Settings => "Defaults for every assignment in this course",
                    })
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
                    .child(tabs(&self.state, tab))
                    .map(|page| match tab {
                        CourseTab::Assignments => match self.progress.as_ref().map(|(_, p)| p) {
                            Some(Ok(p)) => page.child(progress_view(&self.state, p, cx)),
                            Some(Err(e)) => page.child(Caption::new(e.clone())),
                            None => page,
                        },
                        CourseTab::Integrity => page.child(body),
                        CourseTab::Settings => page.child(self.settings.clone()),
                    }),
            )
            .into_any_element()
    }
}

/// Assignments / Integrity / Settings switch, like the assignment page's tabs.
fn tabs(state: &Entity<AppState>, current: CourseTab) -> impl IntoElement {
    let mut row = div().flex().gap_1();
    for (tab, text, icon) in [
        (CourseTab::Assignments, "Assignments", IconName::ListChecks),
        (CourseTab::Integrity, "Academic integrity", IconName::Shield),
        (CourseTab::Settings, "Settings", IconName::Settings),
    ] {
        let state = state.clone();
        row = row.child(
            Button::new(SharedString::from(format!("course-tab-{text}")), text)
                .icon(icon)
                .size(ControlSize::Sm)
                .variant(if tab == current {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        s.course_tab = tab;
                        cx.notify();
                    });
                }),
        );
    }
    row
}

/// What an assignment needs next, in a few words, and how it looks.
fn next_step(a: &AssignmentProgress) -> (String, Tone, IconName) {
    if a.students == 0 {
        (
            "Not fetched yet".to_owned(),
            Tone::Neutral,
            IconName::Download,
        )
    } else if a.rubric.is_none() {
        ("Choose a rubric".to_owned(), Tone::Warning, IconName::List)
    } else if a.failed > 0 {
        (
            format!("{} failed", a.failed),
            Tone::Danger,
            IconName::CircleAlert,
        )
    } else if a.submitted == 0 {
        (
            "No submissions yet".to_owned(),
            Tone::Neutral,
            IconName::CircleDashed,
        )
    } else if a.graded < a.submitted {
        (
            format!("{} to grade", a.submitted - a.graded),
            Tone::Info,
            IconName::Play,
        )
    } else if a.reviewed < a.graded {
        (
            format!("{} to review", a.graded - a.reviewed),
            Tone::Info,
            IconName::Eye,
        )
    } else if a.sent < a.graded {
        ("Ready to publish".to_owned(), Tone::Info, IconName::Upload)
    } else {
        (
            "Sent to Canvas".to_owned(),
            Tone::Success,
            IconName::CircleCheck,
        )
    }
}

/// Every assignment, how far it has come, and what it needs next.
fn progress_view(
    state: &Entity<AppState>,
    progress: &CourseProgress,
    cx: &Context<CourseView>,
) -> AnyElement {
    let theme = cx.theme();
    if progress.assignments.is_empty() {
        return Caption::new("No assignments here. Import one from Canvas (C).").into_any_element();
    }
    let mut list = div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border);
    let mut assignments: Vec<&AssignmentProgress> = progress.assignments.iter().collect();
    assignments.sort_by_cached_key(|a| crate::state::natural_key(&a.name));
    for a in assignments {
        let (next, tone, icon) = next_step(a);
        let counts = format!(
            "{} submitted · {} graded · {} reviewed · {} sent",
            a.submitted, a.graded, a.reviewed, a.sent
        );
        let mean = match (a.mean, a.max_score) {
            (Some(mean), Some(max)) => {
                format!("mean {mean:.1} / {}", tata_core::rubric::fmt_pts(max))
            }
            _ => String::new(),
        };
        let open = state.clone();
        let key = a.key;
        list = list.child(
            div()
                .id(SharedString::from(format!(
                    "progress-{}",
                    key.assignment_id
                )))
                .pressable(
                    gpui_kit::Role::Link,
                    format!("{}, {next}, {counts}", a.name),
                    cx,
                )
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_4()
                .gap_y_1()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(theme.colors.border)
                .hover(|style| style.bg(theme.colors.hover))
                .on_click(move |_, _, cx| {
                    open.update(cx, |s, cx| {
                        s.select(key.course_id, key.assignment_id, cx);
                    });
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(theme.text_size(TextSize::Sm))
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(a.name.clone()),
                        )
                        .child(Caption::new(counts)),
                )
                .when(!mean.is_empty(), |row| row.child(Caption::new(mean)))
                .child(tag(icon, next, tone, cx)),
        );
    }
    list.into_any_element()
}

fn report_view(
    view: &CourseView,
    report: &CourseSimilarity,
    cx: &Context<CourseView>,
) -> impl IntoElement {
    let state = &view.state;
    let theme = cx.theme();
    let course_id = report.course_id;
    let s = state.read(cx);
    let progress = s.course_checks.get(&course_id).cloned();
    let failures = s.check_failures.clone();
    // A failed re-check keeps its old results, so it never reaches `unchecked`.
    let failed_chips: Vec<(u64, String, &str)> = failures
        .iter()
        .filter(|(id, _)| !report.unchecked.iter().any(|u| u.key.assignment_id == **id))
        .map(|(id, reason)| {
            let name = report
                .assignments
                .iter()
                .find(|a| a.key.assignment_id == *id)
                .map_or_else(|| format!("Assignment {id}"), |a| a.name.clone());
            (*id, name, reason.as_str())
        })
        .collect();
    let check = {
        let state = state.clone();
        Button::new(
            "check-course",
            if progress.is_some() {
                "Checking…"
            } else {
                "Check all assignments"
            },
        )
        .icon(IconName::RefreshCw)
        .loading(progress.is_some())
        .disabled(progress.is_some())
        .variant(if report.assignments.len() < 2 {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        })
        .on_click(move |_, _, cx| state.update(cx, |s, cx| s.check_course(course_id, cx)))
    };
    let flagged_pairs = report.pairs.iter().filter(|p| p.flagged).count();
    let flagged_students = report.students.iter().filter(|s| s.flagged).count();
    let mut column = div().flex().flex_col().gap_4().child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_6()
            .child(check)
            .child(stat(
                IconName::ListChecks,
                "Checked",
                format!(
                    "{} of {}",
                    report.assignments.len(),
                    report.assignments.len() + report.unchecked.len()
                ),
                Tone::Neutral,
                cx,
            ))
            .child(stat(
                IconName::Users,
                "Flagged pairs",
                flagged_pairs.to_string(),
                if flagged_pairs > 0 {
                    Tone::Danger
                } else {
                    Tone::Success
                },
                cx,
            ))
            .child(stat(
                IconName::User,
                "Flagged students",
                flagged_students.to_string(),
                if flagged_students > 0 {
                    Tone::Danger
                } else {
                    Tone::Success
                },
                cx,
            )),
    );
    if let Some(p) = progress.as_ref().filter(|p| p.total > 0) {
        #[allow(clippy::cast_precision_loss)]
        let fraction = p.done as f32 / p.total as f32;
        column = column.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(320.))
                        .child(ProgressBar::new("course-check", fraction)),
                )
                .child(Caption::new(format!(
                    "{} of {} · {}",
                    p.done + 1,
                    p.total,
                    p.current
                ))),
        );
    }
    if !report.unchecked.is_empty() || !failed_chips.is_empty() {
        let mut list = div().flex().flex_wrap().gap_1();
        for u in &report.unchecked {
            // The last course check knows why better than "not checked yet".
            let (reason, failed) = failures
                .get(&u.key.assignment_id)
                .map_or((u.reason.as_str(), false), |r| (r.as_str(), true));
            let u_reason = reason;
            list = list.child(
                div()
                    .id(SharedString::from(format!(
                        "unchecked-{}",
                        u.key.assignment_id
                    )))
                    .tooltip(Tooltip::text(format!("{}: {u_reason}", u.name)))
                    .child(tag(
                        if failed {
                            IconName::CircleAlert
                        } else {
                            IconName::CircleDashed
                        },
                        short(&u.name),
                        if failed { Tone::Warning } else { Tone::Neutral },
                        cx,
                    )),
            );
        }
        for (id, name, reason) in failed_chips {
            list = list.child(
                div()
                    .id(SharedString::from(format!("check-failed-{id}")))
                    .tooltip(Tooltip::text(format!("{name}: {reason}")))
                    .child(tag(IconName::CircleAlert, short(&name), Tone::Warning, cx)),
            );
        }
        column = column.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(label(IconName::Info, "Not included (hover for why)", cx))
                .child(list),
        );
    }
    if report.assignments.len() < 2 {
        return column.child(
            EmptyState::new("few-checked", IconName::Search, "Check more assignments").body(
                "Repeat overlap needs similarity results from at least two assignments. Press \
                 Check all assignments.",
            ),
        );
    }
    column = column.child(Caption::new(
        "Flagged: overlap more than chance explains across assignments (1 % false-discovery \
         rate). Each chip is one assignment; click it to compare.",
    ));

    column = column.child(label(IconName::Users, "Pairs", cx));
    let mut pairs = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border);
    for pair in report.pairs.iter().take(view.limit) {
        pairs = pairs.child(pair_row(view, course_id, pair, cx));
    }
    column = column.child(pairs);
    if report.pairs.len() > view.limit {
        let more = report.pairs.len() - view.limit;
        column = column.child(
            div().flex().child(
                Button::new(
                    "more-pairs",
                    format!("Show {} more of {more}", more.min(PAGE)),
                )
                .icon(IconName::ChevronDown)
                .variant(ButtonVariant::Ghost)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.limit += PAGE;
                    cx.notify();
                })),
            ),
        );
    }

    if !report.students.is_empty() {
        column = column.child(label(
            IconName::User,
            "Students whose best match is often unusual",
            cx,
        ));
        let mut students = div()
            .flex()
            .flex_col()
            .rounded(theme.radius(Radius::Lg))
            .border_1()
            .border_color(theme.colors.border);
        for st in &report.students {
            let chips = evidence_chips(
                view,
                course_id,
                (st.student_id, u64::MAX),
                &st.evidence,
                None,
                cx,
            );
            students = students.child(row(
                &st.name,
                st.flagged,
                st.combined_z,
                st.p_value,
                chips,
                cx,
            ));
        }
        column = column.child(students);
    }
    column
}

/// A number with an icon and a caption.
fn stat(
    icon: IconName,
    caption: &'static str,
    value: String,
    tone: Tone,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let color = match tone {
        Tone::Danger => theme.colors.danger,
        Tone::Success => theme.colors.success,
        _ => theme.colors.fg,
    };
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
                        .text_size(theme.text_size(TextSize::Lg))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(value),
                )
                .child(Caption::new(caption)),
        )
}

/// The leading part of an assignment's name ("2.08" of "2.08 Python
/// Lab"), or the name cut short.
fn short(name: &str) -> String {
    let first = name.split_whitespace().next().unwrap_or(name);
    if first.chars().any(|c| c.is_ascii_digit())
        && first.chars().all(|c| c.is_ascii_digit() || c == '.')
    {
        return first.to_owned();
    }
    let mut out: String = name.chars().take(16).collect();
    if name.chars().count() > 16 {
        out.push('…');
    }
    out
}

/// One chip per assignment, strongest first; `pair` opens the comparison,
/// otherwise the assignment's Similarity tab.
fn evidence_chips(
    view: &CourseView,
    course_id: u64,
    row: (u64, u64),
    evidence: &[RepeatEvidence],
    pair: Option<(u64, u64)>,
    cx: &Context<CourseView>,
) -> Div {
    let state = &view.state;
    let row_id = row.0;
    let mut sorted: Vec<&RepeatEvidence> = evidence.iter().collect();
    sorted.sort_by(|a, b| b.similarity.total_cmp(&a.similarity));
    let open = view.open.contains(&row);
    // Folded: only the assignments where the overlap was unusual.
    let shown = if open {
        sorted.len()
    } else {
        sorted
            .iter()
            .filter(|e| e.z >= 2.0)
            .count()
            .clamp(3.min(sorted.len()), FOLDED_CHIPS)
    };
    let hidden = sorted.len() - shown;
    let mut chips = div().flex().flex_wrap().gap_1();
    for e in sorted.into_iter().take(shown) {
        let state = state.clone();
        let assignment = e.assignment_id;
        let tone = if e.similarity >= 50.0 {
            Tone::Danger
        } else if e.similarity >= 35.0 {
            Tone::Warning
        } else {
            Tone::Neutral
        };
        chips = chips.child(
            div()
                .id(SharedString::from(format!(
                    "ev-{row_id}-{}-{assignment}",
                    pair.map_or(0, |p| p.1)
                )))
                .pressable(
                    gpui_kit::Role::Link,
                    format!("{}, {:.0} % similar", e.assignment, e.similarity),
                    cx,
                )
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .rounded(cx.theme().radius(Radius::Md))
                .cursor_pointer()
                .tooltip(Tooltip::text(format!(
                    "{} · {:.0} % similar · z {:.1}",
                    e.assignment, e.similarity, e.z
                )))
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| match pair {
                        Some(p) => s.open_pair(course_id, assignment, p, cx),
                        None => s.open_similarity(course_id, assignment, cx),
                    });
                })
                .child(tag(
                    IconName::FileText,
                    format!("{} · {:.0} %", short(&e.assignment), e.similarity),
                    tone,
                    cx,
                )),
        );
    }
    if hidden > 0 || open {
        let toggle = cx.listener(move |view: &mut CourseView, _: &ClickEvent, _, cx| {
            if !view.open.remove(&row) {
                view.open.insert(row);
            }
            cx.notify();
        });
        chips = chips.child(
            div()
                .id(SharedString::from(format!("ev-more-{}-{}", row.0, row.1)))
                .pressable(
                    gpui_kit::Role::Button,
                    if open { "Show fewer" } else { "Show more" },
                    cx,
                )
                .aria_expanded(open)
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .rounded(cx.theme().radius(Radius::Md))
                .cursor_pointer()
                .on_click(toggle)
                .child(tag(
                    if open {
                        IconName::ChevronUp
                    } else {
                        IconName::Ellipsis
                    },
                    if open {
                        "fewer".to_owned()
                    } else {
                        format!("{hidden} more")
                    },
                    Tone::Neutral,
                    cx,
                )),
        );
    }
    chips
}

/// A pair's or a student's row: who, how unusual, and the evidence below.
fn row(who: &str, flagged: bool, z: f64, p: f64, chips: Div, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .px_4()
        .py_3()
        .border_b_1()
        .border_color(theme.colors.border)
        // The red flag marks it; a red row on every flagged pair is too much.
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
                .when(flagged, |d| {
                    d.child(
                        Icon::new(IconName::Flag)
                            .size(IconSize::Sm)
                            .color(theme.colors.danger),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(200.))
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(FontWeight::MEDIUM)
                        .child(who.to_owned()),
                )
                .child(Caption::new(format!("z {z:.1} · p {}", fmt_p(p)))),
        )
        .child(chips)
}

fn fmt_p(p: f64) -> String {
    if p < 0.001 {
        "< 0.001".to_owned()
    } else {
        format!("{p:.3}")
    }
}

fn pair_row(
    view: &CourseView,
    course_id: u64,
    pair: &RepeatPair,
    cx: &Context<CourseView>,
) -> impl IntoElement + use<> {
    let (a, b) = (pair.student_a, pair.student_b);
    let chips = evidence_chips(view, course_id, (a, b), &pair.evidence, Some((a, b)), cx);
    row(
        &format!("{}  ↔  {}", pair.name_a, pair.name_b),
        pair.flagged,
        pair.combined_z,
        pair.p_value,
        chips,
        cx,
    )
}
