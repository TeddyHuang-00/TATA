//! One assignment: a single "Run all" action, live stage progress, and a
//! table of students with their status, Canvas lateness, and score.

use std::collections::BTreeSet;

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton},
    data_display::{Badge, Tone},
    forms::{CheckboxGroup, Choice, Select, Stepper},
    motion::ProgressBar,
    overlays::Popover,
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use tata_core::{
    edit::TomlFile,
    store::Stage as StoreStage,
    workspace::{Assignment, LibraryKind},
};
use tata_pipeline::{ConvertRecord, ItemStatus, Stage};
use tata_service::{AssignmentKey, SubmissionChangeLine, SubmissionRow};

use crate::{
    state::{AppState, AssignmentTab, Preferences, RenameTarget, run_io},
    views::{
        layout::Width,
        publish::PublishView,
        settings_form::{Level, Part, SettingsForm},
        shell::short_course_name,
        similarity::SimilarityView,
        widgets::{Page, label, message_block, tag, tone_colors},
    },
};

/// One column of the students table, in display order. Student is always shown.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Column {
    Student,
    Submitted,
    Status,
    Deducted,
    Converted,
    Graded,
    Content,
    Final,
}

impl Column {
    const ALL: [Self; 8] = [
        Self::Student,
        Self::Submitted,
        Self::Status,
        Self::Deducted,
        Self::Converted,
        Self::Graded,
        Self::Content,
        Self::Final,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Student => "Student",
            Self::Submitted => "Submitted",
            Self::Status => "Status",
            Self::Deducted => "Deducted",
            Self::Converted => "Converted",
            Self::Graded => "Graded",
            Self::Content => "Content",
            Self::Final => "Final",
        }
    }

    /// The name kept in preferences.
    const fn key(self) -> &'static str {
        match self {
            Self::Student => "student",
            Self::Submitted => "submitted",
            Self::Status => "status",
            Self::Deducted => "deducted",
            Self::Converted => "converted",
            Self::Graded => "graded",
            Self::Content => "content",
            Self::Final => "final",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|column| column.key() == key)
    }

    /// What the column means, in one line, for the header's tooltip.
    const fn hint(self) -> &'static str {
        match self {
            Self::Student => "The student's name",
            Self::Submitted => "When Canvas recorded the submission",
            Self::Status => "The late policy state on Canvas",
            Self::Deducted => "Points Canvas removes for lateness",
            Self::Converted => "Converted here into a gradeable submission",
            Self::Graded => "The rubric grading ran here",
            Self::Content => "Rubric score before Canvas's late deduction",
            Self::Final => "Score the student sees after Canvas's late deduction",
        }
    }

    /// Enough for the header and the widest value it shows.
    const fn width(self) -> f32 {
        match self {
            Self::Student => 180.0,
            Self::Submitted => 72.0,
            Self::Status => 76.0,
            Self::Deducted => 64.0,
            Self::Converted => 84.0,
            Self::Graded | Self::Content => 60.0,
            Self::Final => 48.0,
        }
    }
}

/// One column's box: the name grows, the rest keep their width.
fn column_box(column: Column) -> Div {
    match column {
        Column::Student => div().flex_grow(1.0).min_w(px(column.width())),
        _ => div().flex_none().w(px(column.width())),
    }
}

/// The statuses Canvas accepts, as the service names them.
const STATUSES: [(&str, &str); 5] = [
    ("none", "On time"),
    ("late", "Late"),
    ("missing", "Missing"),
    ("extended", "Extended"),
    ("excused", "Excused"),
];

/// One table row, rebuilt from the store and the live job.
#[derive(Clone, Debug, PartialEq)]
struct StudentRow {
    id: u64,
    name: String,
    submitted: bool,
    converted: Cell,
    graded: Cell,
    /// Local rubric total, TA edits applied, before Canvas's deduction.
    score: Option<f64>,
    /// Score as a share of the maximum, 0–1.
    share: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Empty,
    Working,
    /// Done, with what conversion noticed (unreadable files, skipped figures).
    Ok(Vec<String>),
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
    /// Canvas's submissions and this assignment's change log.
    canvas: Canvas,
    /// The student whose status is being edited, if any.
    draft: Option<StatusDraft>,
    /// Table columns the TA hid; Student is always shown.
    hidden: BTreeSet<Column>,
}

/// Canvas's own view of the assignment, read on open and on refresh.
#[derive(Default)]
struct Canvas {
    rows: Vec<SubmissionRow>,
    changes: Vec<SubmissionChangeLine>,
    loading: bool,
    error: Option<String>,
    /// What `rows` were read for, so a render does not ask twice.
    loaded_for: Option<(u64, u64)>,
}

/// A status change being prepared: a plan, then a confirm.
struct StatusDraft {
    student: u64,
    status: String,
    days: f64,
    /// The first press only arms the write; the second sends it.
    armed: bool,
    sending: bool,
    /// Canvas's answer: the row as re-read, or why it refused.
    outcome: Option<Result<SubmissionRow, String>>,
}

impl StatusDraft {
    fn new(row: &SubmissionRow) -> Self {
        let known = STATUSES.iter().any(|(status, _)| *status == row.status);
        // The stepper moves half a day at a time; start it on that grid.
        #[allow(clippy::cast_precision_loss)]
        let days = ((row.seconds_late as f64 / 86_400.0) * 2.0).round() / 2.0;
        Self {
            student: row.student_id,
            status: if known {
                row.status.clone()
            } else {
                "none".to_owned()
            },
            days: days.max(0.0),
            armed: false,
            sending: false,
            outcome: None,
        }
    }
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
            canvas: Canvas::default(),
            draft: None,
            hidden: Preferences::load()
                .hidden_student_columns
                .iter()
                .filter_map(|key| Column::from_key(key))
                .filter(|column| *column != Column::Student)
                .collect(),
        };
        view.refresh(cx);
        view
    }

    /// Reads Canvas's submissions and the change log, unless already read.
    fn ensure_canvas(&mut self, cx: &mut Context<Self>) {
        let key = self.state.read(cx).selected;
        if key.is_some() && key != self.canvas.loaded_for && !self.canvas.loading {
            self.load_canvas(cx);
        }
    }

    fn load_canvas(&mut self, cx: &mut Context<Self>) {
        let (Some(key), service) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        if self.canvas.loaded_for != Some((key.course_id, key.assignment_id)) {
            self.draft = None;
        }
        let Some(service) = service else {
            self.canvas.error = Some("No workspace is open, so Canvas cannot be read.".to_owned());
            return;
        };
        self.canvas.loading = true;
        self.canvas.error = None;
        self.canvas.loaded_for = Some((key.course_id, key.assignment_id));
        cx.notify();
        run_io(
            cx,
            async move {
                let rows = service.submissions(key).await.map_err(|e| e.to_string())?;
                let changes = service.submission_changes(key).map_err(|e| e.to_string())?;
                Ok::<_, String>((rows, changes))
            },
            |view: &mut Self, result, cx| {
                view.canvas.loading = false;
                match result {
                    Ok((rows, changes)) => {
                        view.canvas.rows = rows;
                        view.canvas.changes = changes;
                    }
                    Err(e) => view.canvas.error = Some(e),
                }
                cx.notify();
            },
        );
    }

    /// Opens the status editor for a student. Reads nothing, writes nothing.
    fn edit_status(&mut self, student_id: u64, cx: &mut Context<Self>) {
        self.draft = self
            .canvas
            .rows
            .iter()
            .find(|row| row.student_id == student_id)
            .map(StatusDraft::new);
        cx.notify();
    }

    /// Keeps the columns the TA left checked, and remembers them.
    fn show_columns(&mut self, visible: &[SharedString], cx: &mut Context<Self>) {
        self.hidden = Column::ALL
            .into_iter()
            .filter(|column| {
                *column != Column::Student
                    && !visible.iter().any(|value| value.as_ref() == column.key())
            })
            .collect();
        let mut preferences = Preferences::load();
        preferences.hidden_student_columns = self
            .hidden
            .iter()
            .map(|column| column.key().to_owned())
            .collect();
        preferences.save();
        cx.notify();
    }

    /// A changed choice only replaces the plan; the armed flag drops so the
    /// write always takes two presses.
    fn replan(
        &mut self,
        student: u64,
        status: Option<String>,
        days: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        let Some(draft) = self.draft.as_mut().filter(|d| d.student == student) else {
            return;
        };
        if let Some(status) = status {
            draft.status = status;
        }
        if let Some(days) = days {
            draft.days = days;
        }
        draft.armed = false;
        draft.outcome = None;
        cx.notify();
    }

    /// Sends the armed plan, then shows Canvas's re-read row or its refusal.
    fn confirm_status(&mut self, cx: &mut Context<Self>) {
        let (Some(draft), Some(key), Some(service)) = (
            self.draft.as_ref().filter(|d| d.armed && !d.sending),
            self.key(cx),
            self.state.read(cx).service.clone(),
        ) else {
            return;
        };
        let (student, (status, days)) = (draft.student, params_for(&draft.status, draft.days));
        let status = status.to_owned();
        if let Some(draft) = self.draft.as_mut() {
            draft.sending = true;
            draft.armed = false;
        }
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .set_submission_status(key, student, &status, days)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                let change = match result {
                    Ok(change) => {
                        if let Some(slot) = view
                            .canvas
                            .rows
                            .iter_mut()
                            .find(|row| row.student_id == change.student_id)
                        {
                            *slot = change.after.clone();
                        }
                        Some(change.after)
                    }
                    Err(e) => {
                        if let Some(draft) = view.draft.as_mut() {
                            draft.sending = false;
                            draft.outcome = Some(Err(e));
                        }
                        cx.notify();
                        return;
                    }
                };
                let lines = view
                    .state
                    .read(cx)
                    .service
                    .as_ref()
                    .and_then(|s| s.submission_changes(key).ok());
                if let Some(lines) = lines {
                    view.canvas.changes = lines;
                }
                if let Some(draft) = view.draft.as_mut() {
                    draft.sending = false;
                    draft.outcome = change.map(Ok);
                }
                cx.notify();
            },
        );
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
            let submitted = sub.submitted_at.is_some();
            let converted = match convert_results.iter().find(|r| r.student_id == student.id) {
                Some(r) => match &r.outcome {
                    Ok(v) => {
                        let rec: Option<ConvertRecord> = serde_json::from_value(v.clone()).ok();
                        Cell::Ok(rec.map_or_else(Vec::new, |r| r.warnings))
                    }
                    Err(e) => Cell::Failed(e.clone()),
                },
                None => Cell::Empty,
            };
            let mut content = None;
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
                            content = Some(scored.report.total);
                            share = (scored.report.max > 0.0)
                                .then(|| scored.report.total / scored.report.max);
                        }
                        Cell::Ok(Vec::new())
                    }
                    Err(e) => Cell::Failed(e.clone()),
                },
                None => Cell::Empty,
            };
            Some(StudentRow {
                id: student.id,
                name: student.display_name().to_owned(),
                submitted,
                converted,
                graded,
                score: content,
                share,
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
        let students_tab = self.state.read(cx).tab == AssignmentTab::Students;
        if students_tab {
            self.ensure_canvas(cx);
        }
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
                    .child(canvas_bar(&self.canvas, &self.hidden, cx))
                    .child(table(
                        &self.state,
                        &self.rows,
                        &self.canvas.rows,
                        &self.hidden,
                        self.draft.as_ref().map(|d| d.student),
                        cx,
                    ))
                    .when_some(self.draft.as_ref(), |page, draft| {
                        page.child(status_editor(
                            draft,
                            self.canvas
                                .rows
                                .iter()
                                .find(|r| r.student_id == draft.student),
                            &self.rows,
                            cx,
                        ))
                    })
                    .child(changes_section(&self.canvas.changes, &self.rows, cx)),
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

/// A completion cell: an icon whose tooltip carries the word. A warning count
/// stays as text because the number is worth reading.
fn cell(cell: &Cell, done: &str, id: SharedString, cx: &App) -> impl IntoElement {
    if let Cell::Ok(warnings) = cell
        && !warnings.is_empty()
    {
        return tag(
            IconName::TriangleAlert,
            warnings_text(warnings.len()),
            Tone::Warning,
            cx,
        )
        .id(id)
        .tooltip(Tooltip::text(format!("{done}\n{}", warnings.join("\n"))));
    }
    let (icon, tone, tip) = match cell {
        Cell::Empty => (IconName::Minus, Tone::Neutral, "not yet".to_owned()),
        Cell::Working => (IconName::LoaderCircle, Tone::Info, "working…".to_owned()),
        Cell::Ok(_) => (IconName::Check, Tone::Success, done.to_owned()),
        Cell::Failed(e) => (IconName::CircleX, Tone::Danger, format!("failed: {e}")),
    };
    let color = tone_colors(tone, cx).1;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .tooltip(Tooltip::text(tip))
        .child(Icon::new(icon).size(IconSize::Sm).color(color))
}

#[allow(clippy::cast_precision_loss)]
fn table(
    state: &Entity<AppState>,
    rows: &[StudentRow],
    canvas: &[SubmissionRow],
    hidden: &BTreeSet<Column>,
    selected: Option<u64>,
    cx: &Context<AssignmentView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let visible: Vec<Column> = Column::ALL
        .iter()
        .copied()
        .filter(|column| !hidden.contains(column))
        .collect();
    // The grid keeps these widths; the table, not the page, scrolls sideways
    // when the window cannot hold them.
    let gaps = 8.0 * (visible.len().saturating_sub(1) as f32);
    let min_width = visible.iter().map(|column| column.width()).sum::<f32>() + gaps + 24.0;
    let row_frame = || div().flex().items_center().gap_2().px_3().py_2();
    let mut body = div().flex().flex_col().min_w(px(min_width)).child(
        row_frame()
            .bg(theme.colors.sunken)
            .children(visible.iter().map(|column| {
                column_box(*column)
                    .id(SharedString::from(format!("head-{}", column.key())))
                    .tooltip(Tooltip::text(column.hint()))
                    .text_size(theme.text_size(TextSize::Xs))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.colors.fg_subtle)
                    .child(column.label())
                    .into_any_element()
            })),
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
        let fact = canvas.iter().find(|c| c.student_id == student_id);
        let mut cells = row_frame();
        for column in &visible {
            cells = cells.child(match column {
                Column::Student => column_box(Column::Student)
                    .id(SharedString::from(format!("name-{student_id}")))
                    .truncate()
                    .tooltip(Tooltip::text(row.name.clone()))
                    .text_size(theme.text_size(TextSize::Sm))
                    .child(row.name.clone())
                    .into_any_element(),
                Column::Submitted => {
                    let mut submitted = column_box(Column::Submitted)
                        .id(SharedString::from(format!("at-{student_id}")))
                        .text_size(theme.text_size(TextSize::Xs))
                        .text_color(theme.colors.fg_muted);
                    submitted = match fact.and_then(|c| c.submitted_at.clone()) {
                        Some(at) => submitted
                            .tooltip(Tooltip::text(at.clone()))
                            .child(submitted_text(Some(&at))),
                        None => submitted.child("—"),
                    };
                    submitted.into_any_element()
                }
                Column::Status => {
                    let status = match fact {
                        Some(fact) => {
                            let view = cx.entity().downgrade();
                            div()
                                .id(SharedString::from(format!("status-{student_id}")))
                                .flex()
                                .min_w_0()
                                .cursor_pointer()
                                .tooltip(Tooltip::text(status_look(&fact.status).2.to_owned()))
                                .on_click(move |_, _, cx| {
                                    let _ = view
                                        .update(cx, |view, cx| view.edit_status(student_id, cx));
                                })
                                .child(status_tag(&fact.status, fact.seconds_late, cx))
                        }
                        None => div()
                            .id(SharedString::from(format!("status-{student_id}")))
                            .flex()
                            .min_w_0()
                            .tooltip(Tooltip::text("no row"))
                            .child(
                                Icon::new(IconName::Minus)
                                    .size(IconSize::Sm)
                                    .color(theme.colors.fg_subtle),
                            ),
                    };
                    column_box(Column::Status).child(status).into_any_element()
                }
                Column::Deducted => column_box(Column::Deducted)
                    .text_size(theme.text_size(TextSize::Sm))
                    .child(fact.map_or_else(
                        || "—".to_owned(),
                        |fact| format!("{:.1}", fact.points_deducted),
                    ))
                    .into_any_element(),
                Column::Converted => column_box(Column::Converted)
                    .child(cell(
                        &row.converted,
                        "converted",
                        format!("conv-{student_id}").into(),
                        cx,
                    ))
                    .into_any_element(),
                Column::Graded => column_box(Column::Graded)
                    .child(cell(
                        &row.graded,
                        "graded",
                        format!("grade-{student_id}").into(),
                        cx,
                    ))
                    .into_any_element(),
                Column::Content => column_box(Column::Content)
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
                    .child(points(row.score))
                    .into_any_element(),
                Column::Final => column_box(Column::Final)
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(theme.text_size(TextSize::Sm))
                    .font_weight(FontWeight::MEDIUM)
                    .child(fact.map_or_else(|| "—".to_owned(), |fact| points(fact.final_score)))
                    .when_some(fact.and_then(drift_note), |d, note| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("drift-{student_id}")))
                                .flex()
                                .tooltip(Tooltip::text(note))
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size(IconSize::Xs)
                                        .color(theme.colors.warning),
                                ),
                        )
                    })
                    .into_any_element(),
            });
        }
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
                .when(selected == Some(student_id), |r| r.bg(theme.colors.hover))
                .border_t_1()
                .border_color(theme.colors.border)
                .when(!row.submitted, |r| r.text_color(theme.colors.fg_subtle))
                .child(cells)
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
    // The header and the body scroll together, inside the card's bounds.
    div()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(
            div()
                .id("students-table-scroll")
                .overflow_x_scroll()
                .child(body),
        )
}

/// The status control above the table: refresh, which columns show, and why
/// Canvas failed.
fn canvas_bar(
    canvas: &Canvas,
    hidden: &BTreeSet<Column>,
    cx: &Context<AssignmentView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let this = cx.entity().downgrade();
    let refresh = Button::new("canvas-refresh", "Refresh from Canvas")
        .icon(IconName::RefreshCw)
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
        .loading(canvas.loading)
        .on_click(move |_, _, cx| {
            let _ = this.update(cx, AssignmentView::load_canvas);
        });
    let choices: Vec<Choice> = Column::ALL
        .iter()
        .filter(|column| **column != Column::Student)
        .map(|column| Choice::new(column.key(), column.label()))
        .collect();
    let selected: Vec<SharedString> = Column::ALL
        .iter()
        .filter(|column| **column != Column::Student && !hidden.contains(*column))
        .map(|column| SharedString::from(column.key()))
        .collect();
    let view = cx.entity().downgrade();
    let columns = Popover::new("student-columns", "Columns", move |_, _| {
        let view = view.clone();
        CheckboxGroup::new("student-columns-picker", choices)
            .selected(selected)
            .on_change(move |values, _, cx| {
                let _ = view.update(cx, |view, cx| view.show_columns(values, cx));
            })
    })
    .icon(IconName::Columns3)
    .variant(ButtonVariant::Ghost)
    .size(ControlSize::Sm);
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(refresh)
        .child(columns)
        .when_some(canvas.error.clone(), |bar, e| {
            bar.child(
                div()
                    .id("canvas-error")
                    .flex()
                    .items_start()
                    .gap_1p5()
                    .min_w(px(200.))
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(theme.colors.danger)
                    .tooltip(Tooltip::text(e.clone()))
                    .child(Icon::new(IconName::OctagonAlert).size(IconSize::Xs))
                    .child(div().flex_1().min_w_0().line_clamp(3).child(e)),
            )
        })
}

/// The plan for one student's status, armed by one press and sent by the next.
fn status_editor(
    draft: &StatusDraft,
    before: Option<&SubmissionRow>,
    rows: &[StudentRow],
    cx: &Context<AssignmentView>,
) -> AnyElement {
    let theme = cx.theme();
    let student = draft.student;
    let name = rows
        .iter()
        .find(|r| r.id == student)
        .map_or_else(|| student.to_string(), |r| r.name.clone());
    let this = cx.entity().downgrade();
    let select = Select::new(
        "late-status",
        STATUSES
            .iter()
            .map(|(value, label)| Choice::new(*value, *label)),
    )
    .label("Canvas status")
    .selected(draft.status.clone())
    .on_change({
        let this = this.clone();
        move |value: &SharedString, _, cx: &mut App| {
            let status = value.to_string();
            let _ = this.update(cx, |view: &mut AssignmentView, cx| {
                view.replan(student, Some(status), None, cx);
            });
        }
    });
    let stepper = Stepper::new("late-days", draft.days)
        .range(0.0, 30.0)
        .step(0.5)
        .precision(1)
        .on_change({
            let this = this.clone();
            move |days, _, cx: &mut App| {
                let _ = this.update(cx, |view: &mut AssignmentView, cx| {
                    view.replan(student, None, Some(days), cx);
                });
            }
        });
    let closable = this.clone();
    let close = IconButton::new("late-close", IconName::X)
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
        .tooltip("Close")
        .on_click(move |_, _, cx| {
            let _ = closable.update(cx, |view: &mut AssignmentView, cx| {
                view.draft = None;
                cx.notify();
            });
        });

    let (arm, cancel, confirm) = (this.clone(), this.clone(), this);
    let buttons = if draft.sending {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("late-send", "Setting…")
                    .loading(true)
                    .disabled(true),
            )
            .into_any_element()
    } else if draft.armed {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new(
                    "late-confirm",
                    format!("Confirm: set status {} for {name}", draft.status),
                )
                .icon(IconName::Send)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = confirm.update(cx, |view: &mut AssignmentView, cx| {
                        view.confirm_status(cx);
                    });
                }),
            )
            .child(
                Button::new("late-cancel", "Cancel")
                    .icon(IconName::X)
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, _, cx| {
                        let _ = cancel.update(cx, |view: &mut AssignmentView, cx| {
                            view.replan(student, None, None, cx);
                        });
                    }),
            )
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("late-arm", "Set on Canvas…")
                    .icon(IconName::Upload)
                    .variant(ButtonVariant::Secondary)
                    .disabled(before.is_none())
                    .on_click(move |_, _, cx| {
                        let _ = arm.update(cx, |view: &mut AssignmentView, cx| {
                            if let Some(draft) = view.draft.as_mut() {
                                draft.armed = true;
                                draft.outcome = None;
                            }
                            cx.notify();
                        });
                    }),
            )
            .into_any_element()
    };

    let plan = before.map_or_else(
        || "This student has no row on Canvas.".to_owned(),
        |before| preview(before, &draft.status, draft.days),
    );
    let outcome = match &draft.outcome {
        None => None,
        Some(Ok(after)) => Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(Badge::new("Canvas verified").tone(Tone::Success))
                .child(Caption::new(format!(
                    "{} · {} s late · {:.1} pts deducted · final {}",
                    after.status,
                    after.seconds_late,
                    after.points_deducted,
                    points(after.final_score)
                )))
                .into_any_element(),
        ),
        Some(Err(e)) => Some(
            div()
                .p_3()
                .rounded(theme.radius(Radius::Lg))
                .bg(theme.colors.danger_subtle)
                .text_size(theme.text_size(TextSize::Sm))
                .child(message_block(
                    e,
                    IconName::OctagonAlert,
                    theme.colors.danger,
                    cx,
                ))
                .into_any_element(),
        ),
    };

    div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(label(
                    IconName::Clock,
                    format!("Canvas status — {name}"),
                    cx,
                )))
                .child(close),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap_4()
                .child(div().min_w(px(180.)).flex_1().max_w(px(280.)).child(select))
                .when(draft.status == "late", |row| {
                    row.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(stepper)
                            .child(Caption::new("days late")),
                    )
                }),
        )
        .child(
            div()
                .text_size(theme.text_size(TextSize::Sm))
                .text_color(theme.colors.fg_muted)
                .child(plan),
        )
        .child(buttons)
        .children(outcome)
        .into_any_element()
}

/// The change log this assignment keeps, newest first.
fn changes_section(
    changes: &[SubmissionChangeLine],
    rows: &[StudentRow],
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let card = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(label(IconName::History, "Recent status changes", cx));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let lines = log_lines(changes, now, |student_id| {
        rows.iter()
            .find(|r| r.id == student_id)
            .map_or_else(|| student_id.to_string(), |r| r.name.clone())
    });
    if lines.is_empty() {
        return card.child(Caption::new(
            "No status changes recorded for this assignment yet.",
        ));
    }
    let mut card = card;
    for line in lines {
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x_3()
                .gap_y_1()
                .text_size(theme.text_size(TextSize::Xs))
                .child(
                    div()
                        .w(px(80.))
                        .flex_none()
                        .text_color(theme.colors.fg_subtle)
                        .child(line.when),
                )
                .child(div().w(px(160.)).truncate().child(line.who))
                .child(
                    div()
                        .w(px(90.))
                        .flex_none()
                        .text_color(theme.colors.fg_muted)
                        .child(line.field),
                )
                .child(div().flex_1().min_w(px(120.)).child(line.value)),
        );
    }
    card
}

/// One log line as shown: when, who, field, and old → new.
struct ChangeLine {
    when: String,
    who: String,
    field: String,
    value: String,
}

fn log_lines(
    changes: &[SubmissionChangeLine],
    now: i64,
    name_of: impl Fn(u64) -> String,
) -> Vec<ChangeLine> {
    changes
        .iter()
        .rev()
        .map(|line| ChangeLine {
            when: ago(now, line.at),
            who: name_of(line.student_id),
            field: line.field.clone(),
            value: format!("{} → {}", json_text(&line.old), json_text(&line.new)),
        })
        .collect()
}

/// `2026-11-01T12:30:00Z` as `Nov 1`, so the cell fits any column; the
/// tooltip keeps the full timestamp.
fn submitted_text(at: Option<&str>) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    at.and_then(|at| {
        let month = at.get(5..7)?.parse::<usize>().ok()?.checked_sub(1)?;
        let day = at.get(8..10)?.parse::<u32>().ok()?;
        Some(format!("{} {day}", MONTHS.get(month)?))
    })
    .unwrap_or_else(|| "—".to_owned())
}

/// A score as one decimal, or a dash.
fn points(value: Option<f64>) -> String {
    value.map_or_else(|| "—".to_owned(), |v| format!("{v:.1}"))
}

/// The icon and colour of one Canvas status, and the name its tooltip shows.
/// An unknown status keeps Canvas's word so nothing is hidden.
fn status_look(status: &str) -> (IconName, Tone, &str) {
    match status {
        "none" => (IconName::CircleCheck, Tone::Success, "On time"),
        "late" => (IconName::Clock, Tone::Warning, "Late"),
        "missing" => (IconName::Ban, Tone::Neutral, "Missing"),
        "extended" => (IconName::CalendarDays, Tone::Info, "Extended"),
        "excused" => (IconName::Shield, Tone::Accent, "Excused"),
        other => (IconName::Clock, Tone::Neutral, other),
    }
}

/// One status cell: the icon carries the state, and only lateness keeps text
/// because that number is worth reading at a glance.
fn status_tag(status: &str, seconds: i64, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, tone, _) = status_look(status);
    let color = tone_colors(tone, cx).1;
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .text_size(theme.text_size(TextSize::Xs))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(Icon::new(icon).size(IconSize::Sm).color(color))
        .when(status == "late" && seconds > 0, |d| {
            d.child(short_duration(seconds))
        })
}

/// Seconds as one unit: the largest whose tenth still reads, with no `2.0`.
#[allow(clippy::cast_precision_loss)]
fn short_duration(seconds: i64) -> String {
    let (value, unit) = match seconds {
        ..=90 => return format!("{seconds} s"),
        91..3_600 => (seconds as f64 / 60.0, "min"),
        3_600..172_800 => (seconds as f64 / 3_600.0, "h"),
        _ => (seconds as f64 / 86_400.0, "d"),
    };
    let value = (value * 10.0).round() / 10.0;
    if value.fract() == 0.0 {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

/// A warning count in words, because the number is worth reading.
fn warnings_text(count: usize) -> String {
    format!("{count} warning{}", if count == 1 { "" } else { "s" })
}

/// Why TATA's local score and Canvas disagree, when they do.
fn drift_note(row: &SubmissionRow) -> Option<String> {
    if row.status != "late" && row.points_deducted > 0.0 {
        Some(format!(
            "Canvas deducts {:.1} point(s) while the status is '{}'",
            row.points_deducted, row.status
        ))
    } else if row.status == "missing" && row.content_score.is_some() {
        Some("Graded here, but Canvas counts no submission".to_owned())
    } else if row.status == "late" && row.seconds_late == 0 && row.points_deducted == 0.0 {
        Some("Canvas says late but counts no lateness".to_owned())
    } else {
        None
    }
}

/// What `set_submission_status` is called with: days ride only with late.
fn params_for(status: &str, days: f64) -> (&str, Option<f64>) {
    (status, (status == "late").then_some(days))
}

/// Whole seconds in `days`, as the service converts it; `None` when the
/// value is not finite, negative, or too large for a `Duration`.
fn days_to_seconds(days: f64) -> Option<u64> {
    std::time::Duration::try_from_secs_f64(days * 86_400.0)
        .ok()
        .map(|d| d.as_secs())
}

/// The armed plan in words: "status none → late · `seconds_late_override` …".
fn preview(before: &SubmissionRow, status: &str, days: f64) -> String {
    match days_to_seconds(days) {
        Some(seconds) if status == "late" => format!(
            "status {} → late · seconds_late_override {} → {seconds}",
            before.status, before.seconds_late
        ),
        _ => format!("status {} → {status}", before.status),
    }
}

/// A logged value as plain text: strings bare, numbers as written.
fn json_text(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// A unix time as how long ago it was.
fn ago(now: i64, at: i64) -> String {
    match (now - at).max(0) {
        seconds @ 0..=59 => format!("{seconds} s ago"),
        seconds @ 60..=3_599 => format!("{} min ago", seconds / 60),
        seconds @ 3_600..=86_399 => format!("{} h ago", seconds / 3_600),
        seconds => format!("{} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &str, seconds: i64, deducted: f64) -> SubmissionRow {
        SubmissionRow {
            student_id: 1,
            name: "Ada Lovelace".to_owned(),
            submitted_at: Some("2026-11-01T12:30:00Z".to_owned()),
            status: status.to_owned(),
            seconds_late: seconds,
            points_deducted: deducted,
            content_score: Some(80.0),
            final_score: Some(80.0 - deducted),
        }
    }

    fn logged(at: i64, field: &str) -> SubmissionChangeLine {
        SubmissionChangeLine {
            at,
            source: "gui".to_owned(),
            student_id: 1,
            field: field.to_owned(),
            old: serde_json::json!("none"),
            new: serde_json::json!("late"),
        }
    }

    #[test]
    fn only_late_carries_the_days() {
        assert_eq!(params_for("late", 1.5), ("late", Some(1.5)));
        assert_eq!(params_for("none", 1.5), ("none", None));
        assert_eq!(params_for("excused", 1.5), ("excused", None));
        assert_eq!(
            STATUSES.map(|(status, _)| status),
            ["none", "late", "missing", "extended", "excused"]
        );
    }

    #[test]
    fn days_become_whole_seconds() {
        assert_eq!(days_to_seconds(1.5), Some(129_600));
        assert_eq!(days_to_seconds(0.0), Some(0));
        assert_eq!(days_to_seconds(-1.0), None);
        assert_eq!(days_to_seconds(f64::NAN), None);
        assert_eq!(days_to_seconds(f64::INFINITY), None);
    }

    #[test]
    fn the_preview_names_the_override_only_for_late() {
        let before = row("none", 0, 0.0);
        assert_eq!(
            preview(&before, "late", 0.5),
            "status none → late · seconds_late_override 0 → 43200"
        );
        assert_eq!(preview(&before, "excused", 0.5), "status none → excused");
    }

    #[test]
    fn drift_is_marked_when_canvas_and_the_status_disagree() {
        assert!(drift_note(&row("excused", 0, 2.0)).is_some());
        assert!(drift_note(&row("late", 0, 0.0)).is_some());
        assert!(drift_note(&row("late", 86_400, 1.0)).is_none());
        assert!(drift_note(&row("none", 0, 0.0)).is_none());

        let mut missing = row("missing", 0, 0.0);
        missing.content_score = None;
        assert!(drift_note(&missing).is_none());
        missing.content_score = Some(80.0);
        assert!(drift_note(&missing).is_some());
    }

    #[test]
    fn the_log_is_empty_when_new_and_newest_first_after() {
        assert!(log_lines(&[], 0, |_| String::new()).is_empty());
        let lines = log_lines(
            &[logged(100, "status"), logged(200, "seconds_late")],
            260,
            |_| "Ada Lovelace".to_owned(),
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].field, "seconds_late");
        assert_eq!(lines[0].value, "none → late");
        assert_eq!(lines[0].when, "1 min ago");
        assert_eq!(lines[1].field, "status");
        assert_eq!(lines[1].who, "Ada Lovelace");
    }

    #[test]
    fn columns_keep_their_names_and_student_stays() {
        assert_eq!(Column::ALL.len(), 8);
        assert_eq!(Column::ALL[0], Column::Student);
        for column in Column::ALL {
            assert_eq!(Column::from_key(column.key()), Some(column));
        }
        assert_eq!(Column::from_key("nope"), None);
        assert!(Column::ALL.iter().all(|column| column.width() > 0.0));
    }

    #[test]
    fn times_and_durations_read_shortly() {
        assert_eq!(submitted_text(Some("2026-11-01T12:30:00Z")), "Nov 1");
        assert_eq!(submitted_text(Some("2026-11-20T18:34:00Z")), "Nov 20");
        assert_eq!(submitted_text(None), "—");
        assert_eq!(submitted_text(Some("not a date")), "—");
        assert_eq!(short_duration(45), "45 s");
        assert_eq!(short_duration(900), "15 min");
        assert_eq!(short_duration(91), "1.5 min");
        assert_eq!(short_duration(3_600), "1 h");
        assert_eq!(short_duration(124_200), "34.5 h");
        assert_eq!(short_duration(172_800), "2 d");
        assert_eq!(short_duration(90), "90 s");
        assert_eq!(ago(1_000, 1_000), "0 s ago");
    }

    #[test]
    fn statuses_are_icons_whose_tooltip_is_the_name() {
        for (status, name) in STATUSES {
            let (icon, _, tooltip) = status_look(status);
            assert_eq!(tooltip, name);
            // Every state keeps its own icon, so colour and shape both tell.
            assert_eq!(
                STATUSES
                    .iter()
                    .filter(|(other, _)| status_look(other).0 == icon)
                    .count(),
                1
            );
        }
        assert_eq!(status_look("weird").2, "weird");
    }

    #[test]
    fn warning_counts_read_as_words() {
        assert_eq!(warnings_text(1), "1 warning");
        assert_eq!(warnings_text(2), "2 warnings");
    }
}
