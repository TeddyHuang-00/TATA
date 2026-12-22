//! One assignment: a single "Run all" action, live stage progress, and a
//! table of students with their status, Canvas lateness, and score.

use std::{collections::BTreeSet, rc::Rc};

use ely_core::{
    buttons::{Button, ButtonVariant, IconButton, SegmentedControl},
    data_display::{Badge, Tone},
    forms::{CheckboxGroup, Choice, Input, InputEvent, Select, TextInput},
    motion::ProgressBar,
    overlays::Popover,
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Pixels, Render, ScrollAnchor, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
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
        widgets::{
            Page, Pressable, label, points, short_duration, status_look, status_tag, tag,
            tone_colors,
        },
    },
};

/// One column of the students table, in display order. Student is always shown.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Column {
    Student,
    Submitted,
    TookPart,
    Status,
    Deducted,
    Converted,
    Graded,
    Content,
    Final,
}

impl Column {
    const ALL: [Self; 9] = [
        Self::Student,
        Self::Submitted,
        Self::TookPart,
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
            Self::TookPart => "Took part",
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
            Self::TookPart => "took_part",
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
            Self::TookPart => "Posts + replies in the discussion; red when short of what is asked",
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
            Self::Submitted | Self::Converted => 84.0,
            Self::Status | Self::TookPart => 76.0,
            Self::Deducted => 64.0,
            Self::Graded | Self::Final => 60.0,
            Self::Content => 72.0,
        }
    }

    /// Whether a press on the header sorts by it.
    const fn sorts(self) -> bool {
        matches!(
            self,
            Self::Student | Self::Submitted | Self::TookPart | Self::Content | Self::Final
        )
    }
}

/// Which students the table lists.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Show {
    #[default]
    All,
    ToReview,
    Ungraded,
    Failed,
    Edited,
    NotSubmitted,
}

impl Show {
    const ALL: [Self; 6] = [
        Self::All,
        Self::ToReview,
        Self::Ungraded,
        Self::Failed,
        Self::Edited,
        Self::NotSubmitted,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::ToReview => "To review",
            Self::Ungraded => "Not graded",
            Self::Failed => "Failed",
            Self::Edited => "Edited",
            Self::NotSubmitted => "Not submitted",
        }
    }

    const fn includes(self, row: &StudentRow) -> bool {
        match self {
            Self::All => true,
            Self::ToReview => row.score.is_some() && !row.reviewed,
            Self::Ungraded => row.submitted && row.score.is_none(),
            Self::Failed => {
                matches!(row.converted, Cell::Failed(_)) || matches!(row.graded, Cell::Failed(_))
            }
            Self::Edited => row.edited,
            Self::NotSubmitted => !row.submitted,
        }
    }
}

/// A column to sort by, and whether the smallest comes first.
type Sort = Option<(Column, bool)>;

/// The rows to list: `show`, then every word of `find` in the name, sorted.
/// Without a sort they keep their order (submitted first, then by name).
fn listed<'a>(
    rows: &'a [StudentRow],
    canvas: &[SubmissionRow],
    show: Show,
    find: &str,
    sort: Sort,
) -> Vec<&'a StudentRow> {
    let words: Vec<String> = find
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut out: Vec<&StudentRow> = rows
        .iter()
        .filter(|row| show.includes(row))
        .filter(|row| {
            let name = row.name.to_lowercase();
            words
                .iter()
                .all(|w| name.contains(w.as_str()) || row.id.to_string() == *w)
        })
        .collect();
    let Some((column, ascending)) = sort else {
        return out;
    };
    let fact = |row: &StudentRow| canvas.iter().find(|c| c.student_id == row.id);
    let turn = |order: std::cmp::Ordering| if ascending { order } else { order.reverse() };
    let score = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => turn(a.total_cmp(&b)),
        // No value goes last either way.
        (a, b) => b.is_some().cmp(&a.is_some()),
    };
    out.sort_by(|a, b| match column {
        Column::Submitted => {
            let at = |row| fact(row).and_then(|f| f.submitted_at.as_deref());
            match (at(a), at(b)) {
                (Some(a), Some(b)) => turn(a.cmp(b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            }
        }
        Column::TookPart => {
            let n = |row: &StudentRow| row.took_part.as_ref().map(|t| t.posts + t.replies);
            match (n(a), n(b)) {
                (Some(x), Some(y)) => turn(x.cmp(&y)),
                (x, y) => y.is_some().cmp(&x.is_some()),
            }
        }
        Column::Content => score(a.score, b.score),
        Column::Final => score(
            fact(a).and_then(|f| f.final_score),
            fact(b).and_then(|f| f.final_score),
        ),
        _ => turn(a.name.cmp(&b.name)),
    });
    out
}

/// "posts + replies", red when short of what the discussion asks for; the
/// tooltip gives the rest.
fn took_part_cell(row: &StudentRow, cx: &Context<AssignmentView>) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let cell = column_box(Column::TookPart)
        .id(SharedString::from(format!("took-{}", row.id)))
        .text_size(theme.text_size(TextSize::Sm));
    let Some(t) = &row.took_part else {
        return cell.child("—").into_any_element();
    };
    let plural = |n: u32, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let mut lines = vec![format!(
        "{}, {}",
        plural(t.posts, "post", "posts"),
        plural(t.replies, "reply", "replies")
    )];
    if (t.counted_posts, t.counted_replies) != (t.posts, t.replies) {
        lines.push(format!(
            "{} long enough to count",
            t.counted_posts + t.counted_replies
        ));
    }
    lines.push(plural(t.words, "word", "words"));
    if t.late > 0 {
        lines.push(format!("{} after the due date", t.late));
    }
    lines.push(format!(
        "{} from classmates",
        plural(t.replies_received, "reply", "replies")
    ));
    match t.meets {
        Some(true) => lines.push("Meets what is asked".to_owned()),
        Some(false) => lines.push("Short of what is asked".to_owned()),
        None => {}
    }
    cell.tooltip(Tooltip::text(lines.join("\n")))
        .when(t.meets == Some(false), |c| {
            c.text_color(theme.colors.danger)
        })
        .child(format!("{} + {}", t.posts, t.replies))
        .into_any_element()
}

/// One column's box: the name grows, the rest keep their width.
fn column_box(column: Column) -> Div {
    match column {
        Column::Student => div().flex_grow(1.0).min_w(px(column.width())),
        _ => div().flex_none().w(px(column.width())),
    }
}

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
    /// The TA changed a rating or feedback.
    edited: bool,
    /// The TA marked the grade reviewed.
    reviewed: bool,
    /// How they took part, for an assignment graded from a discussion.
    took_part: Option<tata_service::ParticipationRow>,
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
    /// What the assignment grades, and linking a discussion topic.
    source: Entity<crate::views::source::SourceView>,
    questions: Entity<crate::views::questions::QuestionsView>,
    /// Class statistics, rebuilt with the rows.
    analysis: Option<tata_service::Analysis>,
    /// Canvas's submissions and this assignment's change log.
    canvas: Canvas,
    /// Table columns the TA hid; Student is always shown.
    hidden: BTreeSet<Column>,
    /// The class results show every criterion (remembered).
    details: bool,
    /// Assignment and tab at the last render, to start a new one at the top.
    shown: Option<(u64, AssignmentTab)>,
    /// Finds students by name (made on first render).
    find: Option<Entity<TextInput>>,
    /// The page's scroll position, and the find field in it.
    scroll: ScrollHandle,
    find_anchor: ScrollAnchor,
    show: Show,
    sort: Sort,
    /// The assignment `find`, `show`, and `sort` were set on.
    listed_for: Option<u64>,
    /// Statuses read from a CSV, waiting to be sent (or why they cannot).
    import: Option<StatusImport>,
    /// How the linked rubric compares with Canvas.
    sync: RubricSyncPanel,
}

/// The linked rubric against Canvas, read in the background.
#[derive(Default)]
struct RubricSyncPanel {
    /// (course, assignment, revision) it was read for.
    loaded_for: Option<(u64, u64, u64)>,
    status: Option<Result<tata_service::RubricSync, String>>,
    busy: bool,
    /// Push was clicked once; the next click sends.
    armed: bool,
}

/// A CSV of statuses on its way to Canvas.
struct StatusImport {
    /// The assignment it was read for; it is never sent to another.
    key: AssignmentKey,
    file: String,
    preview: Result<tata_service::StatusBatch, String>,
    sending: bool,
}

/// Canvas's own view of the assignment, read on open and on refresh.
#[derive(Default)]
struct Canvas {
    rows: Vec<SubmissionRow>,
    changes: Vec<SubmissionChangeLine>,
    loading: bool,
    error: Option<String>,
    /// What `rows` were read for, so a render does not ask twice.
    loaded_for: Option<(u64, u64, u64)>,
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
        let source = cx.new(|cx| crate::views::source::SourceView::new(state.clone(), cx));
        let questions = cx.new(|cx| crate::views::questions::QuestionsView::new(state.clone(), cx));
        let scroll = ScrollHandle::new();
        let mut view = Self {
            state,
            rows: Vec::new(),
            built_for: None,
            similarity,
            publish,
            settings,
            source,
            questions,
            analysis: None,
            canvas: Canvas::default(),
            import: None,
            details: Preferences::load().class_details,
            shown: None,
            find: None,
            find_anchor: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            show: Show::All,
            sort: None,
            listed_for: None,
            sync: RubricSyncPanel::default(),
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

    /// Reads Canvas's submissions and the change log, unless already read
    /// for this assignment at the current Canvas revision.
    fn ensure_canvas(&mut self, cx: &mut Context<Self>) {
        let (selected, revision) = {
            let state = self.state.read(cx);
            (state.selected, state.canvas_revision)
        };
        let key = selected.map(|(course_id, assignment_id)| (course_id, assignment_id, revision));
        // A read of another assignment does not hold this one up.
        if key.is_some() && key != self.canvas.loaded_for {
            self.load_canvas(cx);
        }
    }

    fn load_canvas(&mut self, cx: &mut Context<Self>) {
        let (Some(key), service) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        let revision = self.state.read(cx).canvas_revision;
        let Some(service) = service else {
            self.canvas.error = Some("No workspace is open, so Canvas cannot be read.".to_owned());
            return;
        };
        let target = Some((key.course_id, key.assignment_id, revision));
        // Never show one assignment's rows on another's students.
        if self.canvas.loaded_for.map(|(c, a, _)| (c, a))
            != Some((key.course_id, key.assignment_id))
        {
            self.canvas = Canvas::default();
        }
        self.canvas.loading = true;
        self.canvas.error = None;
        self.canvas.loaded_for = target;
        // Paint the saved rows now; the Canvas answer replaces them below.
        if let Ok(Some(rows)) = service.submissions_cached(key) {
            self.canvas.rows = rows;
        }
        // An ungraded topic has no Canvas assignment: its rows come from the
        // last fetch.
        if self.standalone(cx) {
            self.canvas.loading = false;
            cx.notify();
            return;
        }
        cx.notify();
        run_io(
            cx,
            async move {
                let rows = service.submissions(key).await.map_err(|e| e.to_string())?;
                let changes = service.submission_changes(key).map_err(|e| e.to_string())?;
                Ok::<_, String>((rows, changes))
            },
            move |view: &mut Self, result, cx| {
                if view.canvas.loaded_for != target {
                    return;
                }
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

    /// Whether the open assignment is an ungraded topic with no Canvas
    /// assignment.
    fn standalone(&self, cx: &App) -> bool {
        self.state
            .read(cx)
            .selected_assignment()
            .is_some_and(|a| a.standalone)
    }

    /// Reads how the linked rubric compares with Canvas, once per assignment
    /// and revision (only when a link exists: no network otherwise).
    fn ensure_sync(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        let revision = self.state.read(cx).revision;
        let target = Some((key.course_id, key.assignment_id, revision));
        let same = self.sync.loaded_for.map(|(c, a, _)| (c, a))
            == Some((key.course_id, key.assignment_id));
        if self.sync.loaded_for == target || (same && self.sync.busy) {
            return;
        }
        if !same {
            self.sync = RubricSyncPanel::default();
        }
        self.sync.loaded_for = target;
        self.sync.armed = false;
        if !matches!(service.rubric_link(key), Ok(Some(_))) {
            self.sync.status = None;
            return;
        }
        self.sync.busy = true;
        cx.notify();
        run_io(
            cx,
            async move { service.rubric_sync(key).await.map_err(|e| e.to_string()) },
            move |view: &mut Self, status, cx| {
                if view.sync.loaded_for != target {
                    return;
                }
                view.sync.busy = false;
                view.sync.status = Some(status);
                cx.notify();
            },
        );
    }

    /// Pulls (Canvas's version) or pushes (ours) the linked rubric.
    fn sync_rubric(&mut self, push: bool, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        if push && !self.sync.armed {
            self.sync.armed = true;
            cx.notify();
            return;
        }
        self.sync.busy = true;
        self.sync.armed = false;
        cx.notify();
        run_io(
            cx,
            async move {
                if push {
                    service.push_rubric(key, true).await.map(|p| {
                        let mut lines = vec![format!(
                            "{} Canvas rubric {}.",
                            if p.created { "Created" } else { "Updated" },
                            p.canvas_rubric
                        )];
                        lines.extend(p.notes);
                        lines.join(" ")
                    })
                } else {
                    service.pull_canvas_rubric(key, false).await.map(|d| {
                        let mut lines = vec![format!("“{}” now follows Canvas.", d.saved_as)];
                        if !d.filled.is_empty() {
                            lines.push(format!(
                                "The model wrote notes for {}.",
                                d.filled.join(", ")
                            ));
                        }
                        lines.extend(d.notes);
                        lines.join(" ")
                    })
                }
                .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                if view.key(cx) == Some(key) {
                    view.sync.busy = false;
                }
                view.state.update(cx, |s, cx| {
                    match result {
                        Ok(text) => s.toast(
                            ely_core::feedback::Toast::new("Rubric synced")
                                .body(text)
                                .severity(ely_core::primitives::Severity::Success),
                            cx,
                        ),
                        Err(e) => s.fail(&e, cx),
                    }
                    s.revision += 1;
                    cx.notify();
                });
            },
        );
    }

    /// Asks for a quiz's Student Analysis export and saves its answers.
    #[expect(clippy::unused_self, reason = "called as a view method from the bar")]
    fn pick_quiz_report(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import answers".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| view.import_quiz_report(&path, cx));
            }
        })
        .detach();
    }

    fn import_quiz_report(&self, path: &std::path::Path, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        let result = service.import_quiz_report(key, path);
        self.state.update(cx, |s, cx| {
            match result {
                Ok(q) => s.toast(
                    ely_core::feedback::Toast::new(format!(
                        "Imported {} students' answers to {} questions",
                        q.students,
                        q.questions.len()
                    ))
                    .body("Convert and grade next; grading takes one question at a time.")
                    .severity(ely_core::primitives::Severity::Success),
                    cx,
                ),
                Err(e) => s.fail(&e.to_string(), cx),
            }
            s.reload(cx);
        });
    }

    /// Asks for a CSV of `uid,status[,days]` and previews it against Canvas.
    fn pick_status_csv(&mut self, cx: &mut Context<Self>) {
        // A new file replaces any preview still open.
        self.import = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Preview statuses".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| view.preview_status_csv(&path, cx));
            }
        })
        .detach();
    }

    fn preview_status_csv(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let (Some(key), Some(service)) = (self.key(cx), self.state.read(cx).service.clone()) else {
            return;
        };
        let file = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let requests = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {file}: {e}"))
            .and_then(|text| tata_service::parse_status_csv(&text).map_err(|e| e.to_string()));
        let requests = match requests {
            Ok(requests) => requests,
            Err(e) => {
                self.import = Some(StatusImport {
                    key,
                    file,
                    preview: Err(e),
                    sending: false,
                });
                cx.notify();
                return;
            }
        };
        self.import = Some(StatusImport {
            key,
            file: file.clone(),
            preview: Err("Comparing with Canvas…".to_owned()),
            sending: true,
        });
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .set_submission_statuses(key, &requests, false)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, preview, cx| {
                // Cancelled, or another assignment is open now.
                if view.import.as_ref().is_none_or(|i| i.key != key) {
                    return;
                }
                view.import = Some(StatusImport {
                    key,
                    file,
                    preview,
                    sending: false,
                });
                cx.notify();
            },
        );
    }

    /// Sends the previewed statuses; each is re-read from Canvas.
    fn send_status_csv(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.state.read(cx).service.clone() else {
            return;
        };
        let Some(import) = self.import.as_mut() else {
            return;
        };
        // Where it was previewed, whatever is open now.
        let key = import.key;
        let Ok(batch) = &import.preview else {
            return;
        };
        let requests: Vec<_> = batch.previews.iter().map(|p| p.request.clone()).collect();
        import.sending = true;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .set_submission_statuses(key, &requests, true)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                let shown = view.import.as_ref().is_some_and(|i| i.key == key);
                match result {
                    Ok(batch) => {
                        if shown {
                            view.import = None;
                        }
                        view.state.update(cx, |s, cx| {
                            s.toast(
                                ely_core::feedback::Toast::new(format!(
                                    "Set {} status(es) on Canvas",
                                    batch.changes.len()
                                ))
                                .body("Each one was read back from Canvas and matched.")
                                .severity(ely_core::primitives::Severity::Success),
                                cx,
                            );
                        });
                        if view.key(cx) == Some(key) {
                            view.load_canvas(cx);
                        }
                    }
                    Err(e) if !shown => {
                        view.state.update(cx, |s, cx| s.fail(&e, cx));
                    }
                    Err(e) => {
                        if let Some(import) = view.import.as_mut() {
                            import.sending = false;
                            import.preview = Err(format!(
                                "{e}. Rows before it were sent; refresh to see Canvas now"
                            ));
                        }
                    }
                }
                cx.notify();
            },
        );
    }

    /// The find field; another assignment starts with every student listed.
    fn find_field(
        &mut self,
        assignment: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let field = self
            .find
            .get_or_insert_with(|| {
                let field = cx.new(|cx| TextInput::new(window, cx).placeholder("Find a student…"));
                cx.subscribe(&field, |_, _, event: &InputEvent, cx| {
                    if *event == InputEvent::Changed {
                        cx.notify();
                    }
                })
                .detach();
                field
            })
            .clone();
        if self.listed_for != Some(assignment) {
            self.listed_for = Some(assignment);
            self.show = Show::All;
            self.sort = None;
            if !field.read(cx).text().is_empty() {
                field.update(cx, |f, cx| f.set_text("", cx));
            }
        }
        field
    }

    /// Puts the cursor in the find field.
    pub fn focus_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(field) = &self.find {
            window.focus(&field.focus_handle(cx), cx);
            self.find_anchor.scroll_to(window, cx);
        }
    }

    /// Sorts by a column: its natural way first, then reversed, then as
    /// listed. Scores start from the lowest, which need a look first.
    fn sort_by(&mut self, column: Column, cx: &mut Context<Self>) {
        self.sort = match self.sort {
            Some((c, true)) if c == column => Some((column, false)),
            Some((c, false)) if c == column => None,
            _ => Some((column, true)),
        };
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
        // A preview belongs to the assignment it was made for.
        let open = self.key(cx);
        if self.import.as_ref().is_some_and(|i| Some(i.key) != open) {
            self.import = None;
        }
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
    let reviewed = store.reviewed(assignment.id)?;
    let participation = matches!(
        assignment.source,
        tata_core::workspace::Source::Discussion { .. }
    )
    .then(|| {
        state.service.as_ref().and_then(|service| {
            service
                .participation(tata_service::AssignmentKey {
                    course_id: assignment.course_id,
                    assignment_id: assignment.id,
                })
                .ok()
        })
    })
    .flatten();

    let mut rows: Vec<StudentRow> = roster
        .iter()
        .map(|student| {
            let sub = submission_meta.iter().find(|s| s.student_id == student.id);
            // A student with no Canvas row yet still gets a table row.
            // Posting in a linked discussion counts, though Canvas shows no
            // submission on the assignment.
            let posted = participation.as_ref().is_some_and(|p| {
                p.students
                    .iter()
                    .any(|r| r.student_id == student.id && r.posts + r.replies > 0)
            });
            let submitted = posted || sub.is_some_and(|s| s.submitted_at.is_some());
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
            let edited = store
                .overrides(assignment.id, student.id)
                .is_ok_and(|edits| {
                    edits
                        .iter()
                        .any(|e| e.rating.is_some() || e.feedback.is_some())
                });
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
            StudentRow {
                id: student.id,
                name: student.display_name().to_owned(),
                submitted,
                converted,
                graded,
                score: content,
                share,
                edited,
                reviewed: reviewed.contains(&student.id),
                took_part: participation.as_ref().map(|p| {
                    p.students
                        .iter()
                        .find(|r| r.student_id == student.id)
                        .cloned()
                        .unwrap_or_else(|| tata_service::ParticipationRow {
                            student_id: student.id,
                            ..Default::default()
                        })
                }),
            }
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
            self.ensure_sync(cx);
        }
        let state = self.state.read(cx);
        let Some(assignment) = state.selected_assignment().cloned() else {
            return div().into_any_element();
        };
        let here = Some((assignment.id, self.state.read(cx).tab));
        if self.shown != here {
            self.shown = here;
            self.scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
        }
        let find = self.find_field(assignment.id, window, cx);
        let state = self.state.read(cx);
        let course = state
            .courses
            .iter()
            .find(|c| c.course.id == assignment.course_id)
            .map_or_else(String::new, |c| short_course_name(&c.course.name));
        let job = state.jobs.get(&assignment.id);
        let running = job.is_some_and(|j| j.running);
        let stopping = job.is_some_and(crate::state::Job::stopping);
        let theme = cx.theme();

        let elsewhere = state.running_elsewhere(assignment.id);
        let tab = state.tab;
        let page = header(
            &self.state,
            &assignment,
            course,
            running,
            stopping,
            elsewhere,
            compact,
        );

        let submitted = self.rows.iter().filter(|r| r.submitted).count();
        let graded = self.rows.iter().filter(|r| r.score.is_some()).count();
        let reviewed = self
            .rows
            .iter()
            .filter(|r| r.score.is_some() && r.reviewed)
            .count();
        // A filter nobody matches any more (the last failure was fixed)
        // falls back to everyone.
        let show = if self.rows.iter().any(|r| self.show.includes(r)) {
            self.show
        } else {
            Show::All
        };
        let rows = listed(
            &self.rows,
            &self.canvas.rows,
            show,
            find.read(cx).text(),
            self.sort,
        );
        let mut status = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .gap_6()
                .child(stat("Students", self.rows.len().to_string(), cx))
                .child(stat("Submitted", submitted.to_string(), cx))
                .child(stat("Graded", graded.to_string(), cx))
                .child(stat("Reviewed", reviewed.to_string(), cx)),
        );
        if let Some(job) = job {
            let label = match (job.running, job.stage) {
                (true, _) if job.stopping() => {
                    "Stopping: finishing the students in progress…".to_owned()
                }
                (true, Some(current)) => {
                    format!("{} · {}/{}", current.label(), job.done, job.total)
                }
                (true, None) => "Starting…".to_owned(),
                (false, _) => match &job.error {
                    Some(e) => format!("Stopped: {e}"),
                    None if job.cancel.is_cancelled() => "Stopped".to_owned(),
                    None => match job.failed() {
                        0 => "Finished".to_owned(),
                        n => format!("Finished, {n} failed (see their rows)"),
                    },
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
        let quiz = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });

        div()
            .id("assignment-scroll")
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_y_scroll()
            .child(match tab {
                AssignmentTab::Students => page
                    .child(tabs(&self.state, tab, quiz))
                    .child(grading_setup(&self.state, &assignment, cx))
                    .children(sync_strip(&self.sync, cx))
                    .child(status)
                    .when_some(self.analysis.as_ref(), |page, a| {
                        page.child(insights(a, self.details, cx))
                    })
                    .child(canvas_bar(
                        &self.canvas,
                        &self.hidden,
                        self.rows.iter().any(|r| r.took_part.is_some()),
                        quiz,
                        cx,
                    ))
                    .when_some(self.import.as_ref(), |page, import| {
                        page.child(import_card(import, cx))
                    })
                    .when(!self.rows.is_empty(), |page| {
                        page.child(
                            list_bar(&find, &self.rows, rows.len(), show, cx)
                                .id("list-bar")
                                .anchor_scroll(Some(self.find_anchor.clone())),
                        )
                    })
                    .child(table(
                        &self.state,
                        &rows,
                        self.rows.is_empty(),
                        &self.canvas.rows,
                        &self.hidden,
                        self.sort,
                        cx,
                    ))
                    .child(changes_section(&self.canvas.changes, &self.rows, cx)),
                AssignmentTab::Questions => page
                    .child(tabs(&self.state, tab, quiz))
                    .child(self.questions.clone()),
                AssignmentTab::Similarity => page
                    .child(tabs(&self.state, tab, quiz))
                    .child(self.similarity.clone()),
                AssignmentTab::Publish if assignment.standalone => {
                    page.child(tabs(&self.state, tab, quiz)).child(
                        ely_core::feedback::EmptyState::new(
                            "publish-standalone",
                            IconName::MessageSquare,
                            "Nothing to publish for an ungraded discussion",
                        )
                        .body(
                            "No Canvas assignment grades this topic, so its grades and feedback \
                             stay here. Export them from the students' table, or link the topic \
                             to an assignment that grades it.",
                        ),
                    )
                }
                AssignmentTab::Publish => page
                    .child(tabs(&self.state, tab, quiz))
                    .child(self.publish.clone()),
                AssignmentTab::Settings => {
                    let level = Level::Assignment(assignment.course_id, assignment.id);
                    self.settings
                        .update(cx, |form, cx| form.set_level(level, cx));
                    page.child(tabs(&self.state, tab, quiz))
                        .child(self.source.clone())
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
    stopping: bool,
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
        Button::new("stop", if stopping { "Stopping…" } else { "Stop" })
            .icon(IconName::Pause)
            .variant(ButtonVariant::Outline)
            .disabled(stopping)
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
    // Say what students hand in when it is not a plain assignment.
    let subtitle = match assignment.source {
        tata_core::workspace::Source::Submission => course,
        tata_core::workspace::Source::Discussion { .. } if assignment.standalone => {
            format!("{course} · Ungraded discussion")
        }
        tata_core::workspace::Source::Discussion { .. } => format!("{course} · Discussion"),
        tata_core::workspace::Source::Quiz { .. } => format!("{course} · Quiz"),
    };
    let page = Page::new(assignment.name.clone())
        .subtitle(subtitle)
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
    // A disabled control says why, and what frees it.
    let busy = elsewhere.map_or_else(
        || "A run is going; wait for it or press Stop".to_owned(),
        |source| {
            format!(
                "{} is running this assignment; wait for it to finish",
                source.label()
            )
        },
    );
    let tip = |text: String| if disabled { busy.clone() } else { text };
    let run_one = |stage: Stage| {
        let state = state.clone();
        let target = assignment.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            let target = target.clone();
            state.update(cx, |s, cx| s.run(&target, vec![stage], cx));
        }
    };
    let export = {
        let state = state.clone();
        let target = assignment.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            state.update(cx, |s, cx| s.export(&target, cx));
        }
    };
    let again = {
        let state = state.clone();
        let target = assignment.clone();
        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| {
            let target = target.clone();
            state.update(cx, |s, cx| s.grade_again(&target, None, cx));
        }
    };
    if compact {
        let mut row = div().flex().flex_wrap().gap_1();
        row = row.child(
            Button::new("export-grades", "Export")
                .icon(IconName::FileJson)
                .variant(ButtonVariant::Ghost)
                .on_click(export),
        );
        row = row.child(
            Button::new("grade-all-again", "Grade all again")
                .icon(IconName::RotateCcw)
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_click(again),
        );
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
        let page = page.action(
            IconButton::new("export-grades", IconName::FileJson)
                .tooltip("Export grades and the class report")
                .variant(ButtonVariant::Ghost)
                .on_click(export),
        );
        let page = page.action(
            IconButton::new("grade-all-again", IconName::RotateCcw)
                .tooltip(tip(
                    "Grade everyone again, even unchanged (edits are kept)".to_owned()
                ))
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_click(again),
        );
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
                .tooltip(tip(format!("{} only ({key})", stage.label())))
                .variant(ButtonVariant::Ghost)
                .disabled(disabled)
                .on_click(run_one(stage)),
            )
        })
    }
}

/// Class results at a glance: spread and how each criterion went.
fn insights(
    a: &tata_service::Analysis,
    details: bool,
    cx: &Context<AssignmentView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let toggle = Button::new(
        "class-details",
        if details {
            "Hide criteria"
        } else {
            "Show criteria"
        },
    )
    .icon(if details {
        IconName::ChevronUp
    } else {
        IconName::ChevronDown
    })
    .size(ControlSize::Sm)
    .variant(ButtonVariant::Ghost)
    .on_click(cx.listener(|view, _, _, cx| {
        view.details = !view.details;
        let mut prefs = Preferences::load();
        prefs.class_details = view.details;
        prefs.save();
        cx.notify();
    }));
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
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(label(IconName::ChartColumn, "Class results", cx))
                .child(toggle),
        )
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
    for c in a.criteria.iter().filter(|_| details) {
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

/// The assignment's tabs; Questions only for a quiz.
fn tabs(state: &Entity<AppState>, current: AssignmentTab, quiz: bool) -> impl IntoElement {
    let mut row = div().flex().gap_1();
    for (tab, label, icon) in [
        (AssignmentTab::Students, "Students", IconName::Users),
        (AssignmentTab::Questions, "Questions", IconName::ListChecks),
        (AssignmentTab::Similarity, "Similarity", IconName::Search),
        (AssignmentTab::Publish, "Publish", IconName::Upload),
        (AssignmentTab::Settings, "Settings", IconName::Settings),
    ] {
        if tab == AssignmentTab::Questions && !quiz {
            continue;
        }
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
                    // A quiz's rubric comes from its questions, without a
                    // model.
                    let quiz =
                        matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });
                    let state = state.clone();
                    let target = assignment.clone();
                    Button::new(
                        "draft-rubric",
                        match (drafting, quiz) {
                            (true, _) => "Drafting…",
                            (false, true) => "One criterion per question",
                            (false, false) => "Draft with AI",
                        },
                    )
                    .icon(if quiz {
                        IconName::ListChecks
                    } else {
                        IconName::WandSparkles
                    })
                    .variant(if current_rubric.is_none() {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Ghost
                    })
                    .loading(drafting)
                    .disabled(drafting || (!quiz && current_provider.is_none()))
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
        .children(canvas_rubric_strip(
            state,
            assignment,
            current_provider.is_some(),
            cx,
        ))
}

/// What to do about the rubric on Canvas, or about criteria the model has
/// no notes for.
fn canvas_rubric_strip(
    state: &Entity<AppState>,
    assignment: &Assignment,
    has_model: bool,
    cx: &App,
) -> Option<impl IntoElement> {
    use tata_service::RubricSuggestion;
    let theme = cx.theme();
    let s = state.read(cx);
    let service = s.service.as_ref()?;
    let key = AssignmentKey {
        course_id: assignment.course_id,
        assignment_id: assignment.id,
    };
    let setup = service.grading_setup(key).ok()?;
    let busy = s.drafting.contains(&assignment.id);
    let strip = |icon, text: String| {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .mt_1()
            .p_3()
            .rounded(theme.radius(Radius::Md))
            .bg(theme.colors.info_subtle)
            .text_size(theme.text_size(TextSize::Sm))
            .child(Icon::new(icon).size(IconSize::Sm).color(theme.colors.info))
            .child(div().flex_1().min_w(px(220.)).child(text))
    };
    let target = assignment.clone();
    let action = |id: &'static str,
                  text: &'static str,
                  run: fn(&mut AppState, &Assignment, &mut Context<AppState>)| {
        let state = state.clone();
        let target = target.clone();
        Button::new(id, text)
            .variant(ButtonVariant::Secondary)
            .size(ControlSize::Sm)
            .loading(busy)
            .disabled(busy)
            .on_click(move |_, _, cx| state.update(cx, |s, cx| run(s, &target, cx)))
    };
    if let Some(info) = &setup.canvas_rubric {
        let summary = format!(
            "“{}” on Canvas: {} {}, {} pts",
            info.title,
            info.criteria.len(),
            if info.criteria.len() == 1 {
                "criterion"
            } else {
                "criteria"
            },
            tata_core::rubric::fmt_pts(info.points)
        );
        match info.suggestion {
            RubricSuggestion::Import => {
                let notes = match (info.without_notes.len(), has_model) {
                    (0, _) => String::new(),
                    (n, true) => format!(
                        " The model will write notes for the {n} {} without a description.",
                        if n == 1 { "criterion" } else { "criteria" }
                    ),
                    (n, false) => format!(
                        " {n} {} {} no description; choose a model to have it write notes.",
                        if n == 1 { "criterion" } else { "criteria" },
                        if n == 1 { "has" } else { "have" }
                    ),
                };
                return Some(
                    strip(IconName::ListChecks, format!("{summary}.{notes}")).child(action(
                        "use-canvas-rubric",
                        "Grade with it",
                        AppState::import_canvas_rubric,
                    )),
                );
            }
            RubricSuggestion::Link => {
                return Some(
                    strip(
                        IconName::ListChecks,
                        format!("{summary}, the same as this rubric."),
                    )
                    .child(action(
                        "link-canvas-rubric",
                        "Link them",
                        AppState::link_canvas_rubric,
                    )),
                );
            }
            RubricSuggestion::None => {}
        }
    }
    let rubric = s
        .pipeline
        .as_ref()?
        .workspace
        .rubric(setup.rubric.as_deref()?)
        .ok()?;
    let empty = rubric
        .criteria
        .iter()
        .filter(|c| c.desc.trim().is_empty() && c.levels().iter().all(|l| l.guidance.is_empty()))
        .count();
    (empty > 0).then(|| {
        strip(
            IconName::CircleAlert,
            if empty == 1 {
                "1 criterion has no notes for the model.".to_owned()
            } else {
                format!("{empty} criteria have no notes for the model.")
            },
        )
        .when(has_model, |d| {
            d.child(action(
                "fill-rubric-notes",
                "Write notes with the model",
                AppState::fill_rubric_notes,
            ))
        })
    })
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
        return div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .tooltip(Tooltip::text(format!("{done}\n{}", warnings.join("\n"))))
            .child(
                Icon::new(IconName::TriangleAlert)
                    .size(IconSize::Xs)
                    .color(cx.theme().colors.warning),
            )
            .child(
                div()
                    .text_size(cx.theme().text_size(TextSize::Xs))
                    .text_color(cx.theme().colors.warning)
                    .child(warnings.len().to_string()),
            );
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

/// Above the table: find a student, and which students are listed.
fn list_bar(
    find: &Entity<TextInput>,
    rows: &[StudentRow],
    listed: usize,
    show: Show,
    cx: &Context<AssignmentView>,
) -> Div {
    let mut shows = SegmentedControl::new("students-show", show.label()).size(ControlSize::Sm);
    let mut choices = 0;
    for option in Show::ALL {
        let count = rows.iter().filter(|r| option.includes(r)).count();
        // Only what there is: an all-graded class has no "Not graded".
        if option == Show::All || (count > 0 && count < rows.len()) || option == show {
            choices += 1;
            shows = shows.segment(option.label(), format!("{} {count}", option.label()), None);
        }
    }
    let this = cx.entity().downgrade();
    let shows = shows.on_change(move |value, _, cx| {
        let picked = Show::ALL.into_iter().find(|s| s.label() == value.as_ref());
        if let Some(picked) = picked {
            let _ = this.update(cx, |view, cx| {
                view.show = picked;
                cx.notify();
            });
        }
    });
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(
            div().w(px(220.)).child(
                Input::new(find)
                    .size(ControlSize::Sm)
                    .prefix(Icon::new(IconName::Search).size(IconSize::Sm))
                    .clearable(),
            ),
        )
        .when(choices > 1, |bar| bar.child(shows))
        .when(listed < rows.len(), |bar| {
            bar.child(Caption::new(format!("{listed} of {}", rows.len())))
        })
}

#[allow(clippy::cast_precision_loss)]
fn table(
    state: &Entity<AppState>,
    rows: &[&StudentRow],
    no_students: bool,
    canvas: &[SubmissionRow],
    hidden: &BTreeSet<Column>,
    sort: Sort,
    cx: &Context<AssignmentView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let discussion = rows.iter().any(|row| row.took_part.is_some());
    let visible: Vec<Column> = Column::ALL
        .iter()
        .copied()
        .filter(|column| !hidden.contains(column))
        .filter(|column| discussion || *column != Column::TookPart)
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
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(column.label())
                    .when_some(sort.filter(|(c, _)| c == column), |head, (_, ascending)| {
                        head.child(
                            Icon::new(if ascending {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            })
                            .size(IconSize::Xs),
                        )
                    })
                    .when(column.sorts(), |head| {
                        let column = *column;
                        head.pressable(
                            gpui_kit::Role::ColumnHeader,
                            format!("Sort by {}", column.label()),
                            cx,
                        )
                        .hover(|style| style.text_color(theme.colors.fg))
                        .on_click(cx.listener(move |view, _, _, cx| view.sort_by(column, cx)))
                    })
                    .into_any_element()
            })),
    );
    if rows.is_empty() {
        body = body.child(div().p_6().child(Caption::new(if no_students {
            "No students yet. Press Run all to fetch submissions from Canvas."
        } else {
            "No student matches."
        })));
    }
    // Previous and next in a review follow the list as it is now.
    let order: Rc<[u64]> = rows.iter().map(|r| r.id).collect();
    for row in rows {
        let error = match (&row.converted, &row.graded) {
            (Cell::Failed(e), _) | (_, Cell::Failed(e)) => Some(e.clone()),
            _ => None,
        };
        let open = state.clone();
        let order = order.clone();
        let student_id = row.id;
        let fact = canvas.iter().find(|c| c.student_id == student_id);
        let mut cells = row_frame();
        for column in &visible {
            cells = cells.child(match column {
                Column::Student => column_box(Column::Student)
                    .id(SharedString::from(format!("name-{student_id}")))
                    .flex()
                    .items_center()
                    .gap_1()
                    .tooltip(Tooltip::text(if row.reviewed {
                        format!("{} (reviewed)", row.name)
                    } else {
                        row.name.clone()
                    }))
                    .text_size(theme.text_size(TextSize::Sm))
                    .child(div().min_w_0().truncate().child(row.name.clone()))
                    .when(row.reviewed, |cell| {
                        cell.child(
                            Icon::new(IconName::Eye)
                                .size(IconSize::Xs)
                                .color(theme.colors.fg_subtle),
                        )
                    })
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
                Column::TookPart => took_part_cell(row, cx),
                Column::Status => {
                    let status = match fact {
                        Some(fact) => div()
                            .id(SharedString::from(format!("status-{student_id}")))
                            .flex()
                            .min_w_0()
                            .tooltip(Tooltip::text(status_look(&fact.status).2.to_owned()))
                            .child(status_tag(&fact.status, fact.seconds_late, cx)),
                        None => div()
                            .id(SharedString::from(format!("status-{student_id}")))
                            .flex()
                            .min_w_0()
                            .tooltip(Tooltip::text("Not read from Canvas yet"))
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
                    .child(fact.filter(|fact| fact.points_deducted > 0.0).map_or_else(
                        || "—".to_owned(),
                        |fact| format!("{:.1}", fact.points_deducted),
                    ))
                    .into_any_element(),
                Column::Converted if fact.is_some_and(|f| f.not_fetched) => {
                    column_box(Column::Converted)
                        .id(SharedString::from(format!("conv-{student_id}")))
                        .tooltip(Tooltip::text(
                            "Submitted on Canvas, not fetched yet. Run Fetch to download it.",
                        ))
                        .text_size(theme.text_size(TextSize::Xs))
                        .text_color(theme.colors.warning)
                        .child("not fetched")
                        .into_any_element()
                }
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
                .pressable(
                    gpui_kit::Role::Button,
                    row.score.map_or_else(
                        || format!("{}, not graded", row.name),
                        |score| {
                            let seen = if row.reviewed { ", reviewed" } else { "" };
                            format!("{}, score {score:.1}{seen}", row.name)
                        },
                    ),
                    cx,
                )
                .flex()
                .flex_col()
                .cursor_pointer()
                .hover(|style| style.bg(theme.colors.hover))
                .on_click(move |_, _, cx| {
                    open.update(cx, |s, cx| s.review_in(student_id, &order, cx));
                })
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
                // A vertical wheel must not drift the table sideways, and a
                // sideways gesture must not reach the page's own y-scroller.
                .restrict_scroll_to_axis()
                .on_scroll(|event, window, cx| {
                    if claims_horizontal(event.delta.pixel_delta(window.line_height())) {
                        cx.stop_propagation();
                    }
                })
                .child(body),
        )
}

/// Whether a scroll is a sideways gesture the table should keep for itself.
fn claims_horizontal(delta: gpui_kit::Point<Pixels>) -> bool {
    delta.x.abs() > delta.y.abs()
}

/// The status control above the table: refresh, which columns show, and why
/// Canvas failed.
fn canvas_bar(
    canvas: &Canvas,
    hidden: &BTreeSet<Column>,
    discussion: bool,
    quiz: bool,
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
    let offered = |column: &&Column| {
        **column != Column::Student && (discussion || **column != Column::TookPart)
    };
    let choices: Vec<Choice> = Column::ALL
        .iter()
        .filter(offered)
        .map(|column| Choice::new(column.key(), column.label()))
        .collect();
    let selected: Vec<SharedString> = Column::ALL
        .iter()
        .filter(|column| offered(column) && !hidden.contains(*column))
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
    let csv = {
        let this = cx.entity().downgrade();
        Button::new("status-csv", "Statuses from a CSV…")
            .icon(IconName::FileSpreadsheet)
            .variant(ButtonVariant::Ghost)
            .size(ControlSize::Sm)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, AssignmentView::pick_status_csv);
            })
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_3()
        .child(refresh)
        .when(quiz, |bar| {
            let this = cx.entity().downgrade();
            bar.child(
                Button::new("quiz-report", "Import quiz report…")
                    .icon(IconName::ListChecks)
                    .variant(ButtonVariant::Secondary)
                    .size(ControlSize::Sm)
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, AssignmentView::pick_quiz_report);
                    }),
            )
        })
        .child(columns)
        .child(csv)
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

/// The linked rubric against Canvas: nothing when in step, else what changed
/// on which side and the way to settle it.
fn sync_strip(sync: &RubricSyncPanel, cx: &Context<AssignmentView>) -> Option<impl IntoElement> {
    use tata_service::SyncState;
    let theme = cx.theme();
    let status = match sync.status.as_ref()? {
        Ok(status) => status,
        Err(e) => {
            return Some(
                div()
                    .p_3()
                    .rounded(theme.radius(Radius::Md))
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(theme.colors.danger)
                    .child(format!("Could not compare the rubric with Canvas: {e}")),
            );
        }
    };
    if status.state == SyncState::InSync
        || (status.state == SyncState::NotLinked && status.library_rubric.is_none())
    {
        return None;
    }
    // The Canvas rubric is gone; the local one is still here, so push makes it
    // again (and only push makes sense).
    let gone = status.state == SyncState::NotLinked;
    let lines = |title: &str, changes: &[tata_service::RubricChange]| {
        let mut list = div().flex().flex_col().gap_0p5();
        if !changes.is_empty() {
            list = list.child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_owned()),
            );
            for c in changes {
                list = list.child(format!(
                    "{}: {}{}",
                    c.criterion,
                    c.what,
                    if c.structural {
                        " (changes scores)"
                    } else {
                        ""
                    }
                ));
            }
        }
        list
    };
    let pull = Button::new("rubric-pull", "Use Canvas's version")
        .icon(IconName::Download)
        .variant(ButtonVariant::Secondary)
        .size(ControlSize::Sm)
        .loading(sync.busy)
        .disabled(sync.busy)
        .on_click(cx.listener(|view, _, _, cx| view.sync_rubric(false, cx)));
    let push = Button::new(
        "rubric-push",
        if sync.armed {
            "Confirm: update Canvas"
        } else {
            "Send mine to Canvas…"
        },
    )
    .icon(IconName::Upload)
    .variant(if sync.armed {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Secondary
    })
    .size(ControlSize::Sm)
    .loading(sync.busy)
    .disabled(sync.busy)
    .on_click(cx.listener(|view, _, _, cx| view.sync_rubric(true, cx)));
    let both = status.state == SyncState::BothChanged;
    let mut note = Vec::new();
    if !status.also_used_by.is_empty() && !status.canvas_changes.is_empty() {
        note.push(format!(
            "Canvas's version also changes the rubric for {}.",
            status.also_used_by.join(", ")
        ));
    }
    if !status.shares_descriptions {
        note.push(
            "Your notes stay private; only names, levels, and points go to Canvas.".to_owned(),
        );
    }
    let note = note.join(" ");
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(theme.radius(Radius::Md))
            .bg(if both {
                theme.colors.warning_subtle
            } else {
                theme.colors.info_subtle
            })
            .text_size(theme.text_size(TextSize::Sm))
            .child(label(
                IconName::ListChecks,
                if gone {
                    "Canvas no longer has this rubric: send yours to put it back"
                } else if both {
                    "The rubric changed both here and on Canvas: choose one"
                } else {
                    "The rubric is out of step with Canvas"
                },
                cx,
            ))
            .child(lines("Changed on Canvas", &status.canvas_changes))
            .child(lines("Changed here", &status.local_changes))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(!status.canvas_changes.is_empty(), |d| d.child(pull))
                    .when(!status.local_changes.is_empty() || gone, |d| d.child(push)),
            )
            .when(!note.is_empty(), |d| d.child(Caption::new(note))),
    )
}

/// A CSV's statuses next to what Canvas has now, with one button to send.
fn import_card(import: &StatusImport, cx: &Context<AssignmentView>) -> impl IntoElement {
    let theme = cx.theme();
    let mut card = div()
        .flex()
        .flex_col()
        .gap_2()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .text_size(theme.text_size(TextSize::Sm))
        .child(label(
            IconName::FileSpreadsheet,
            format!("Statuses from {}", import.file),
            cx,
        ))
        .child(Caption::new(
            "Each line: student id, status (none, late, missing, extended, or excused), and \
             days late for late; a header row is fine.",
        ));
    let cancel = Button::new("status-csv-cancel", "Cancel")
        .icon(IconName::X)
        .variant(ButtonVariant::Ghost)
        .disabled(import.sending)
        .on_click(cx.listener(|view, _, _, cx| {
            view.import = None;
            cx.notify();
        }));
    match &import.preview {
        Err(e) => {
            card = card
                .child(
                    div()
                        .text_color(if import.sending {
                            theme.colors.fg_muted
                        } else {
                            theme.colors.danger
                        })
                        .child(e.clone()),
                )
                .child(div().flex().child(cancel));
        }
        Ok(batch) => {
            for p in &batch.previews {
                let days = p
                    .request
                    .days
                    .map_or_else(String::new, |d| format!(", {d} day(s) late"));
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(p.before.name.clone()),
                        )
                        .child(status_tag(&p.before.status, p.before.seconds_late, cx))
                        .child(Icon::new(IconName::ArrowRight).size(IconSize::Sm))
                        .child(format!("{}{days}", status_look(&p.request.status).2)),
                );
            }
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new(
                            "status-csv-send",
                            if import.sending {
                                "Setting on Canvas…".to_owned()
                            } else {
                                format!("Set {} on Canvas", batch.previews.len())
                            },
                        )
                        .icon(IconName::Send)
                        .variant(ButtonVariant::Primary)
                        .disabled(import.sending || batch.previews.is_empty())
                        .on_click(cx.listener(|view, _, _, cx| view.send_status_csv(cx))),
                    )
                    .child(cancel)
                    .child(Caption::new("Nothing is sent until you press Set.")),
            );
        }
    }
    card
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
            field: field_name(&line.field).to_owned(),
            value: format!(
                "{} → {}",
                logged_text(&line.field, &line.old),
                logged_text(&line.field, &line.new)
            ),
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

/// Why TATA's local score and Canvas disagree, when they do.
fn drift_note(row: &SubmissionRow) -> Option<String> {
    if row.status != "late" && row.points_deducted > 0.0 {
        Some(format!(
            "Canvas deducts {:.1} point(s) while the status is '{}'",
            row.points_deducted,
            status_look(&row.status).2
        ))
    } else if row.status == "missing" && row.content_score.is_some() {
        Some("Graded here, but Canvas counts no submission".to_owned())
    } else if row.status == "late" && row.seconds_late == 0 && row.points_deducted == 0.0 {
        Some("Canvas says late but counts no lateness".to_owned())
    } else {
        None
    }
}

/// A logged field as the table names it.
fn field_name(field: &str) -> &str {
    match field {
        "status" => "Status",
        "seconds_late" => "Lateness",
        "points_deducted" => "Deducted",
        other => other,
    }
}

/// A logged value as the table shows it.
fn logged_text(field: &str, value: &serde_json::Value) -> String {
    match (field, value.as_str(), value.as_i64()) {
        ("status", Some(status), _) => status_look(status).2.to_owned(),
        ("seconds_late", _, Some(0)) => "none".to_owned(),
        ("seconds_late", _, Some(seconds)) => short_duration(seconds),
        _ => json_text(value),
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
    use gpui_kit::Point;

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
            not_fetched: false,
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
        let mut lateness = logged(200, "seconds_late");
        lateness.old = serde_json::json!(0);
        lateness.new = serde_json::json!(43_200);
        let lines = log_lines(&[logged(100, "status"), lateness], 260, |_| {
            "Ada Lovelace".to_owned()
        });
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].field, "Lateness");
        assert_eq!(lines[0].value, "none → 12 h");
        assert_eq!(lines[0].when, "1 min ago");
        assert_eq!(lines[1].field, "Status");
        assert_eq!(lines[1].value, "On time → Late");
        assert_eq!(lines[1].who, "Ada Lovelace");
    }

    #[test]
    fn columns_keep_their_names_and_student_stays() {
        assert_eq!(Column::ALL.len(), 9);
        assert_eq!(Column::ALL[0], Column::Student);
        for column in Column::ALL {
            assert_eq!(Column::from_key(column.key()), Some(column));
        }
        assert_eq!(Column::from_key("nope"), None);
        assert!(Column::ALL.iter().all(|column| column.width() > 0.0));
    }

    #[test]
    fn the_list_filters_finds_and_sorts() {
        let student = |id, name: &str, score: Option<f64>| StudentRow {
            id,
            name: name.to_owned(),
            submitted: id != 3,
            converted: Cell::Empty,
            graded: if id == 2 {
                Cell::Failed("timed out".to_owned())
            } else {
                Cell::Empty
            },
            score,
            share: None,
            edited: id == 1,
            reviewed: id == 4,
            took_part: None,
        };
        let rows = [
            student(1, "Ada Lovelace", Some(90.0)),
            student(2, "Alan Turing", None),
            student(4, "Grace Hopper", Some(70.0)),
            student(3, "Kurt Gödel", None),
        ];
        let ids = |show, find, sort| -> Vec<u64> {
            listed(&rows, &[], show, find, sort)
                .iter()
                .map(|r| r.id)
                .collect()
        };
        assert_eq!(ids(Show::All, "", None), [1, 2, 4, 3]);
        assert_eq!(ids(Show::ToReview, "", None), [1]);
        assert_eq!(ids(Show::Ungraded, "", None), [2]);
        assert_eq!(ids(Show::Failed, "", None), [2]);
        assert_eq!(ids(Show::Edited, "", None), [1]);
        assert_eq!(ids(Show::NotSubmitted, "", None), [3]);
        assert_eq!(ids(Show::All, "HOP grace", None), [4]);
        assert_eq!(ids(Show::All, "2", None), [2]);
        // Students without a score stay last either way.
        let by = |ascending| Some((Column::Content, ascending));
        assert_eq!(ids(Show::All, "", by(true)), [4, 1, 2, 3]);
        assert_eq!(ids(Show::All, "", by(false)), [1, 4, 2, 3]);
    }

    #[test]
    fn sideways_scrolls_are_claimed_but_vertical_ones_are_not() {
        assert!(claims_horizontal(Point::new(px(3.0), px(0.4))));
        assert!(!claims_horizontal(Point::new(px(0.0), px(12.0))));
        assert!(!claims_horizontal(Point::new(px(2.0), px(2.0))));
    }

    #[test]
    fn times_and_durations_read_shortly() {
        assert_eq!(submitted_text(Some("2026-11-01T12:30:00Z")), "Nov 1");
        assert_eq!(submitted_text(Some("2026-11-20T18:34:00Z")), "Nov 20");
        assert_eq!(submitted_text(None), "—");
        assert_eq!(submitted_text(Some("not a date")), "—");
        assert_eq!(ago(1_000, 1_000), "0 s ago");
    }
}
