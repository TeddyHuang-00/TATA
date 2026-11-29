//! One assignment: a single "Run all" action, live stage progress, and a
//! table of students with their status and score.

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton},
    data_display::{Badge, Tone},
    forms::{Choice, Select},
    layout::Page,
    motion::ProgressBar,
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder, px,
};
use tata_core::{
    edit::TomlFile,
    store::Stage as StoreStage,
    workspace::{Assignment, LibraryKind},
};
use tata_pipeline::{ConvertRecord, ItemStatus, Stage};

use crate::{
    state::{AppState, AssignmentTab, RenameTarget},
    views::{
        layout::Width,
        publish::PublishView,
        settings_form::{Level, Part, SettingsForm},
        shell::short_course_name,
        similarity::SimilarityView,
        widgets::{label, tag},
    },
};

/// One table row, rebuilt from the store and the live job.
#[derive(Clone, Debug, PartialEq)]
struct StudentRow {
    id: u64,
    name: String,
    submitted: bool,
    late: bool,
    converted: Cell,
    graded: Cell,
    score: Option<String>,
    /// Score as a share of the maximum, 0–1.
    share: Option<f64>,
    /// What conversion noticed (unreadable files, skipped figures).
    warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Empty,
    Working,
    Ok(Option<String>),
    Failed(String),
}

pub struct AssignmentView {
    state: Entity<AppState>,
    rows: Vec<StudentRow>,
    /// What `rows` were built from, so unchanged state skips the rebuild.
    built_for: Option<(u64, usize, bool, u64)>,
    similarity: Entity<SimilarityView>,
    publish: Entity<PublishView>,
    /// This assignment's settings (overrides of the course and workspace).
    settings: Entity<SettingsForm>,
    /// Class statistics, rebuilt with the rows.
    analysis: Option<tata_service::Analysis>,
}

impl AssignmentView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |this, _, cx| {
            this.refresh(cx);
            cx.notify();
        })
        .detach();
        let similarity = cx.new(|cx| SimilarityView::new(state.clone(), cx));
        let publish = cx.new(|cx| PublishView::new(state.clone(), cx));
        let settings =
            cx.new(|cx| SettingsForm::new(state.clone(), Level::Workspace, Part::Both, cx));
        let mut view = Self {
            state,
            rows: Vec::new(),
            built_for: None,
            similarity,
            publish,
            settings,
            analysis: None,
        };
        view.refresh(cx);
        view
    }

    fn refresh(&mut self, cx: &App) {
        let state = self.state.read(cx);
        let Some(assignment) = state.selected_assignment() else {
            self.rows.clear();
            self.built_for = None;
            return;
        };
        let job = state.jobs.get(&assignment.id);
        let key = (
            assignment.id,
            job.map_or(0, |j| j.done + j.summaries.len() * 10_000),
            job.is_some_and(|j| j.running),
            state.revision,
        );
        if self.built_for == Some(key) {
            return;
        }
        self.built_for = Some(key);
        self.rows = build_rows(state, assignment).unwrap_or_default();
        self.analysis = state.service.as_ref().and_then(|service| {
            service
                .analysis(tata_service::AssignmentKey {
                    course_id: assignment.course_id,
                    assignment_id: assignment.id,
                })
                .ok()
        });
    }
}

fn build_rows(state: &AppState, assignment: &Assignment) -> anyhow::Result<Vec<StudentRow>> {
    let Some(pipeline) = &state.pipeline else {
        return Ok(Vec::new());
    };
    let store = &pipeline.store;
    let roster = store.students(assignment.course_id)?;
    let submission_meta = store.submissions(assignment.id)?;
    let convert_results = store.stage_results(assignment.id, StoreStage::Convert)?;
    let grade_results = store.stage_results(assignment.id, StoreStage::Grade)?;
    let rubric = pipeline
        .workspace
        .settings(assignment)
        .ok()
        .and_then(|s| s.grading.rubric)
        .and_then(|name| pipeline.workspace.rubric(&name).ok());
    let job = state.jobs.get(&assignment.id);

    let mut rows: Vec<StudentRow> = roster
        .iter()
        .filter_map(|student| {
            let sub = submission_meta
                .iter()
                .find(|s| s.student_id == student.id)?;
            let mut warnings = Vec::new();
            let submitted = sub.submitted_at.is_some();
            let converted = match convert_results.iter().find(|r| r.student_id == student.id) {
                Some(r) => match &r.outcome {
                    Ok(v) => {
                        let rec: Option<ConvertRecord> = serde_json::from_value(v.clone()).ok();
                        warnings = rec.map_or_else(Vec::new, |r| r.warnings);
                        Cell::Ok(
                            (!warnings.is_empty())
                                .then(|| format!("{} warning(s)", warnings.len())),
                        )
                    }
                    Err(e) => Cell::Failed(e.clone()),
                },
                None => Cell::Empty,
            };
            let mut score_text = None;
            let mut share = None;
            let graded = match grade_results.iter().find(|r| r.student_id == student.id) {
                Some(r) => match &r.outcome {
                    Ok(v) => {
                        if let (Some(rubric), Ok(record)) = (
                            &rubric,
                            serde_json::from_value::<tata_pipeline::GradeRecord>(v.clone()),
                        ) && let Ok(Ok(scored)) = tata_pipeline::score_student(
                            store,
                            rubric,
                            assignment.id,
                            student.id,
                            &record.response,
                        ) {
                            score_text = Some(format!(
                                "{:.1} / {:.1}",
                                scored.report.total, scored.report.max
                            ));
                            share = (scored.report.max > 0.0)
                                .then(|| scored.report.total / scored.report.max);
                        }
                        Cell::Ok(None)
                    }
                    Err(e) => Cell::Failed(e.clone()),
                },
                None => Cell::Empty,
            };
            Some(StudentRow {
                id: student.id,
                name: student.display_name().to_owned(),
                submitted,
                late: sub.late,
                converted,
                graded,
                score: score_text,
                share,
                warnings,
            })
        })
        .collect();

    // Live progress wins over stored results while a job runs.
    if let Some(job) = job.filter(|j| j.running) {
        let current = job.stage;
        for row in &mut rows {
            let progress = job.students.get(&row.id);
            for (stage, cell) in [
                (Stage::Convert, &mut row.converted),
                (Stage::Grade, &mut row.graded),
            ] {
                if current == Some(stage) {
                    match progress.filter(|p| p.stage == stage) {
                        Some(p) => {
                            if let ItemStatus::Failed(m) = &p.status {
                                *cell = Cell::Failed(m.clone());
                            }
                        }
                        None if row.submitted => *cell = Cell::Working,
                        None => {}
                    }
                }
            }
        }
    }
    rows.sort_by(|a, b| b.submitted.cmp(&a.submitted).then(a.name.cmp(&b.name)));
    Ok(rows)
}

impl Render for AssignmentView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let compact = Width::of(window) == Width::Compact;
        let state = self.state.read(cx);
        let Some(assignment) = state.selected_assignment().cloned() else {
            return div().into_any_element();
        };
        let course = state
            .courses
            .iter()
            .find(|c| c.course.id == assignment.course_id)
            .map_or_else(String::new, |c| short_course_name(&c.course.name));
        let job = state.jobs.get(&assignment.id);
        let running = job.is_some_and(|j| j.running);
        let theme = cx.theme();

        let elsewhere = state.running_elsewhere(assignment.id);
        let tab = state.tab;
        let page = header(
            &self.state,
            &assignment,
            course,
            running,
            elsewhere,
            compact,
        );

        let submitted = self.rows.iter().filter(|r| r.submitted).count();
        let graded = self.rows.iter().filter(|r| r.score.is_some()).count();
        let mut status = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .gap_6()
                .child(stat("Students", self.rows.len().to_string(), cx))
                .child(stat("Submitted", submitted.to_string(), cx))
                .child(stat("Graded", graded.to_string(), cx)),
        );
        if let Some(job) = job {
            let label = match (job.running, job.stage) {
                (true, Some(current)) => {
                    format!("{} · {}/{}", current.label(), job.done, job.total)
                }
                (true, None) => "Starting…".to_owned(),
                (false, _) => match &job.error {
                    Some(e) => format!("Stopped: {e}"),
                    None if job.cancel.is_cancelled() => "Stopped".to_owned(),
                    None => "Finished".to_owned(),
                },
            };
            status = status
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(div().flex_1().min_w(px(160.)).max_w(px(320.)).child(
                            if job.running {
                                ProgressBar::new("job-progress", job.fraction())
                            } else {
                                ProgressBar::new("job-progress", 1.0)
                            },
                        ))
                        .child(
                            div()
                                .text_size(theme.text_size(TextSize::Sm))
                                .text_color(if job.error.is_some() {
                                    theme.colors.danger
                                } else {
                                    theme.colors.fg_muted
                                })
                                .child(label),
                        ),
                )
                .children(job.notices.iter().map(|n| Caption::new(n.clone())));
        }

        div()
            .id("assignment-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(match tab {
                AssignmentTab::Students => page
                    .child(tabs(&self.state, tab))
                    .child(grading_setup(&self.state, &assignment, cx))
                    .child(status)
                    .when_some(self.analysis.as_ref(), |page, a| {
                        page.child(insights(a, cx))
                    })
                    .child(table(&self.state, &self.rows, cx)),
                AssignmentTab::Similarity => page
                    .child(tabs(&self.state, tab))
                    .child(self.similarity.clone()),
                AssignmentTab::Publish => page
                    .child(tabs(&self.state, tab))
                    .child(self.publish.clone()),
                AssignmentTab::Settings => {
                    let level = Level::Assignment(assignment.course_id, assignment.id);
                    self.settings
                        .update(cx, |form, cx| form.set_level(level, cx));
                    page.child(tabs(&self.state, tab))
                        .child(self.settings.clone())
                }
            })
            .into_any_element()
    }
}

/// Title, course, and the run controls.
fn header(
    state: &Entity<AppState>,
    assignment: &Assignment,
    course: String,
    running: bool,
    elsewhere: Option<tata_core::store::Source>,
    compact: bool,
) -> Page {
    let app_state = state.clone();
    let target = assignment.clone();
    let primary = if let Some(source) = elsewhere {
        // Another front end (the CLI or an MCP agent) holds the run lock.
        Button::new(
            "running-elsewhere",
            format!("Running in {}", source.label()),
        )
        .icon(IconName::Hourglass)
        .variant(ButtonVariant::Outline)
        .disabled(true)
    } else if running {
        let state = app_state;
        let id = assignment.id;
        Button::new("stop", "Stop")
            .icon(IconName::Pause)
            .variant(ButtonVariant::Outline)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| s.cancel(id, cx)))
    } else {
        Button::new("run-all", "Run all")
            .icon(IconName::Play)
            .variant(ButtonVariant::Primary)
            .on_click(move |_, _, cx| {
                let target = target.clone();
                app_state.update(cx, |s, cx| s.run(&target, Stage::ALL.to_vec(), cx));
            })
    };

    let rename_state = state.clone();
    let key = (assignment.course_id, assignment.id);
    let page = Page::new(assignment.name.clone())
        .subtitle(course)
        .action(
            IconButton::new("rename-assignment", IconName::Pencil)
                .tooltip("Rename (F2)")
                .on_click(move |_, _, cx| {
                    rename_state.update(cx, |s, cx| {
                        s.start_rename(Some(RenameTarget::Assignment(key.0, key.1)), cx);
                    });
                }),
        )
        .action(primary);
    // The single stages: icons with tooltips in the header, or labelled
    // buttons on a row of their own on narrow windows.
    let disabled = running || elsewhere.is_some();
    let run_one = |stage: Stage| {
        let state = state.clone();
        let target = assignment.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            let target = target.clone();
            state.update(cx, |s, cx| s.run(&target, vec![stage], cx));
        }
    };
    if compact {
        let mut row = div().flex().flex_wrap().gap_1();
        for stage in Stage::ALL {
            row = row.child(
                Button::new(
                    SharedString::from(format!("stage-{}", stage.label())),
                    stage.label(),
                )
                .icon(stage_icon(stage))
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_click(run_one(stage)),
            );
        }
        page.child(row)
    } else {
        Stage::ALL.into_iter().fold(page, |page, stage| {
            let key = match stage {
                Stage::Fetch => "F",
                Stage::Convert => "P",
                Stage::Grade => "G",
                Stage::Score => "S",
            };
            page.action(
                IconButton::new(
                    SharedString::from(format!("stage-{}", stage.label())),
                    stage_icon(stage),
                )
                .tooltip(format!("{} only ({key})", stage.label()))
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_click(run_one(stage)),
            )
        })
    }
}

/// Class results at a glance: spread and how each criterion went.
fn insights(a: &tata_service::Analysis, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let mut bands = div().flex().flex_wrap().gap_1();
    for (band, n) in a.bands.iter().filter(|(_, n)| *n > 0) {
        bands = bands.child(tag(
            IconName::ChartBar,
            format!("{band}: {n}"),
            Tone::Neutral,
            cx,
        ));
    }
    let mut card = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(label(IconName::ChartColumn, "Class results", cx))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_6()
                .child(stat(
                    "Mean",
                    format!(
                        "{:.1} / {}",
                        a.mean,
                        tata_core::rubric::fmt_pts(a.max_points)
                    ),
                    cx,
                ))
                .child(stat("Median", format!("{:.1}", a.median), cx))
                .child(stat(
                    "Range",
                    format!("{:.0}–{:.0}", a.lowest, a.highest),
                    cx,
                ))
                .child(bands),
        );
    for c in &a.criteria {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let full = c.full_credit.clamp(0.0, 100.0) as u32;
        let mut ratings = div().flex().flex_wrap().gap_1();
        for (level, n) in &c.ratings {
            ratings = ratings.child(Badge::new(format!("{level} {n}")).tone(Tone::Neutral));
        }
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
                .text_size(theme.text_size(TextSize::Xs))
                .child(div().w(px(240.)).truncate().child(c.name.clone()))
                .child(
                    div()
                        .w(px(200.))
                        .h(px(8.))
                        .rounded(theme.radius(Radius::Sm))
                        .bg(theme.colors.sunken)
                        .child(
                            div()
                                .h_full()
                                .w(px(2.0 * f32::from(u16::try_from(full).unwrap_or(100))))
                                .rounded(theme.radius(Radius::Sm))
                                .bg(theme.colors.success),
                        ),
                )
                .child(Caption::new(format!(
                    "{full} % full credit · avg {:.0} %",
                    c.mean_percent
                )))
                .child(ratings),
        );
    }
    card
}

/// Students / Similarity switch.
fn tabs(state: &Entity<AppState>, current: AssignmentTab) -> impl IntoElement {
    let mut row = div().flex().gap_1();
    for (tab, label, icon) in [
        (AssignmentTab::Students, "Students", IconName::Users),
        (AssignmentTab::Similarity, "Similarity", IconName::Search),
        (AssignmentTab::Publish, "Publish", IconName::Upload),
        (AssignmentTab::Settings, "Settings", IconName::Settings),
    ] {
        let state = state.clone();
        row = row.child(
            Button::new(SharedString::from(format!("tab-{label}")), label)
                .icon(icon)
                .size(ControlSize::Sm)
                .variant(if tab == current {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.set_tab(tab, cx))),
        );
    }
    row
}

/// "Grading with" chips: pick the rubric and model for this assignment.
fn grading_setup(state: &Entity<AppState>, assignment: &Assignment, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let s = state.read(cx);
    let Some(pipeline) = &s.pipeline else {
        return div();
    };
    let ws = &pipeline.workspace;
    let settings = ws.settings(assignment).ok();
    let current_rubric = settings.as_ref().and_then(|s| s.grading.rubric.clone());
    let current_provider = settings.as_ref().and_then(|s| s.grading.provider.clone());
    let missing = current_rubric.is_none() || current_provider.is_none();

    let picker = |kind: LibraryKind, key: &'static str, current: Option<&str>| {
        let names = ws.library_names(kind).unwrap_or_default();
        let path = assignment.config_path();
        let state = state.clone();
        let choices = names.iter().map(|n| Choice::new(n.clone(), n.clone()));
        let mut select = Select::new(SharedString::from(format!("pick-{key}")), choices)
            .label(key)
            .placeholder(if names.is_empty() {
                "None in the library yet"
            } else {
                "Choose…"
            })
            .disabled(names.is_empty())
            .on_change(move |value, _, cx| {
                let saved = TomlFile::open(&path).and_then(|mut f| {
                    f.set("grading", key, value.as_ref())?;
                    f.save()
                });
                state.update(cx, |s, cx| {
                    if let Err(e) = saved {
                        s.fail(&e.to_string(), cx);
                    }
                    s.revision += 1;
                    cx.notify();
                });
            });
        if let Some(current) = current {
            select = select.selected(current.to_owned());
        }
        div().flex_1().max_w(px(360.)).child(select)
    };
    let label = |text: &'static str| {
        div()
            .w(px(72.))
            .text_size(theme.text_size(TextSize::Sm))
            .text_color(theme.colors.fg_muted)
            .child(text)
    };
    div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(if missing {
            theme.colors.warning
        } else {
            theme.colors.border
        })
        .when(missing, |d| {
            d.bg(theme.colors.warning_subtle).child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Choose a rubric and a model to grade this assignment."),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .child(label("Rubric"))
                .child(picker(
                    LibraryKind::Rubric,
                    "rubric",
                    current_rubric.as_deref(),
                ))
                .child(div().pl_2().child({
                    let drafting = s.drafting.contains(&assignment.id);
                    let state = state.clone();
                    let target = assignment.clone();
                    Button::new(
                        "draft-rubric",
                        if drafting {
                            "Drafting…"
                        } else {
                            "Draft with AI"
                        },
                    )
                    .icon(IconName::WandSparkles)
                    .variant(if current_rubric.is_none() {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    })
                    .loading(drafting)
                    .disabled(drafting || current_provider.is_none())
                    .on_click(move |_, _, cx| {
                        let target = target.clone();
                        state.update(cx, |s, cx| s.draft_rubric(&target, cx));
                    })
                })),
        )
        .child(
            div()
                .flex()
                .items_center()
                .child(label("Model"))
                .child(picker(
                    LibraryKind::Provider,
                    "provider",
                    current_provider.as_deref(),
                )),
        )
}

fn stat(label: &'static str, value: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .text_size(theme.text_size(TextSize::Xl))
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(Caption::new(label))
}

/// The icon of a pipeline stage, wherever it is shown.
pub const fn stage_icon(stage: Stage) -> IconName {
    match stage {
        Stage::Fetch => IconName::Download,
        Stage::Convert => IconName::FileCode,
        Stage::Grade => IconName::Sparkles,
        Stage::Score => IconName::SquareFunction,
    }
}

fn cell(cell: &Cell, cx: &App) -> impl IntoElement {
    // Wrapped so the badge keeps its natural width inside the grid column.
    div().flex().child(match cell {
        Cell::Empty => tag(IconName::Minus, "not yet", Tone::Neutral, cx),
        Cell::Working => tag(IconName::LoaderCircle, "working…", Tone::Info, cx),
        Cell::Ok(None) => tag(IconName::Check, "done", Tone::Success, cx),
        Cell::Ok(Some(note)) => tag(IconName::TriangleAlert, note.clone(), Tone::Warning, cx),
        Cell::Failed(_) => tag(IconName::CircleX, "failed", Tone::Danger, cx),
    })
}

fn table(state: &Entity<AppState>, rows: &[StudentRow], cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let header = |label: &'static str| {
        div()
            .text_size(theme.text_size(TextSize::Xs))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.colors.fg_subtle)
            .child(label)
    };
    let row_frame = || {
        div()
            .grid()
            .grid_cols(5)
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
    };
    let mut body = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(
            row_frame()
                .bg(theme.colors.sunken)
                .rounded_t(theme.radius(Radius::Lg))
                .child(header("Student"))
                .child(header("Submission"))
                .child(header("Converted"))
                .child(header("Graded"))
                .child(header("Score")),
        );
    if rows.is_empty() {
        body = body.child(div().p_6().child(Caption::new(
            "No students yet — press Run all to fetch submissions from Canvas.",
        )));
    }
    for row in rows {
        let error = match (&row.converted, &row.graded) {
            (Cell::Failed(e), _) | (_, Cell::Failed(e)) => Some(e.clone()),
            _ => None,
        };
        let open = state.clone();
        let student_id = row.id;
        body = body.child(
            div()
                .id(SharedString::from(format!("student-{student_id}")))
                .flex()
                .flex_col()
                .when(row.submitted, |r| {
                    r.cursor_pointer()
                        .hover(|style| style.bg(theme.colors.hover))
                        .on_click(move |_, _, cx| {
                            open.update(cx, |s, cx| s.review(Some(student_id), cx));
                        })
                })
                .border_t_1()
                .border_color(theme.colors.border)
                .when(!row.submitted, |r| r.text_color(theme.colors.fg_subtle))
                .child(
                    row_frame()
                        .child(
                            div()
                                .truncate()
                                .text_size(theme.text_size(TextSize::Sm))
                                .child(row.name.clone()),
                        )
                        .child(div().flex().child(match (row.submitted, row.late) {
                            (false, _) => tag(IconName::Ban, "missing", Tone::Neutral, cx),
                            (true, true) => tag(IconName::Clock, "late", Tone::Warning, cx),
                            (true, false) => {
                                tag(IconName::CircleCheck, "on time", Tone::Success, cx)
                            }
                        }))
                        .child(
                            div()
                                .id(SharedString::from(format!("conv-{student_id}")))
                                .flex()
                                .when(!row.warnings.is_empty(), |d| {
                                    d.tooltip(Tooltip::text(row.warnings.join("\n")))
                                })
                                .child(cell(&row.converted, cx)),
                        )
                        .child(cell(&row.graded, cx))
                        .child(
                            div()
                                .text_size(theme.text_size(TextSize::Sm))
                                .font_weight(FontWeight::MEDIUM)
                                // Only low scores are tinted, so they stand out.
                                .when_some(row.share, |d, share| {
                                    if share < 0.6 {
                                        d.text_color(theme.colors.danger)
                                    } else if share < 0.8 {
                                        d.text_color(theme.colors.warning)
                                    } else {
                                        d
                                    }
                                })
                                .child(row.score.clone().unwrap_or_else(|| "—".to_owned())),
                        ),
                )
                .when_some(error, |r, e| {
                    // Long errors (a model's reply) fold to two lines.
                    r.child(
                        div()
                            .id(SharedString::from(format!("err-{student_id}")))
                            .flex()
                            .items_start()
                            .gap_1p5()
                            .px_3()
                            .pb_2()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(theme.colors.danger)
                            .tooltip(Tooltip::text(e.clone()))
                            .child(Icon::new(IconName::OctagonAlert).size(IconSize::Xs))
                            .child(div().flex_1().min_w_0().line_clamp(2).child(e)),
                    )
                }),
        );
    }
    body
}
