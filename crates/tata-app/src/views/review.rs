//! Reviewing one student's grade: their submission on the left, each
//! criterion on the right with a one-click rating override.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use ely_core::{
    buttons::{Button, ButtonVariant, SegmentedControl},
    data_display::{Badge, Tone},
    feedback::{EmptyState, Toast},
    forms::{Choice, Input, Select, Stepper, TextInput},
    layout::resize_handle,
    primitives::{Icon, IconName, Severity},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
    typography::Caption,
};
use ely_documents::MarkdownRenderer;
use gpui_kit::{
    App, AppContext as _, Axis, Context, EmptyView, Entity, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px,
};
use tata_core::workspace::Assignment;
use tata_service::{AssignmentKey, GradeView, SubmissionRow};

use crate::{
    state::{AppState, run_io},
    views::{
        layout::Width,
        widgets::{
            Pressable, label, level_tone, message_block, points, rating_chip, short_duration,
            status_look, status_tag, tag, tone_colors,
        },
    },
};

/// The statuses Canvas accepts, as the service names them.
const STATUSES: [(&str, &str); 5] = [
    ("none", "On time"),
    ("late", "Late"),
    ("missing", "Missing"),
    ("extended", "Extended"),
    ("excused", "Excused"),
];

/// Everything shown for one student, loaded when the selection changes.
struct Loaded {
    key: (u64, u64, u64),
    name: String,
    /// Whether Canvas records a submission from this student.
    submitted: bool,
    /// The converted submission, cut at its figures.
    pieces: Vec<Piece>,
    /// Pages rendered for visual grading (PDFs and the like).
    pages: Vec<PathBuf>,
    /// Images go to the model with the text.
    visual: bool,
    /// The grade as the service reports it (same view as CLI and MCP).
    grade: Option<GradeView>,
    /// Students in review order, for previous/next.
    order: Vec<u64>,
    /// For a discussion: the whole topic, this student's entries marked.
    thread: Option<SharedString>,
}

/// Part of a submission as shown.
enum Piece {
    Text(SharedString),
    /// Figure number and its saved image, when found.
    Figure(usize, Option<PathBuf>),
}

/// Dragging the edge between the submission and the grading panel.
struct PanelDrag;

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

/// Course, assignment, and Canvas revision of a class's rows.
type ClassKey = (u64, u64, u64);

/// Canvas's row for the student on screen. The class is read once per review
/// and shared by every student in it.
#[derive(Default)]
struct CanvasStatus {
    row: Option<SubmissionRow>,
    draft: Option<StatusDraft>,
    error: Option<String>,
    /// The student `row` and `draft` are for.
    student: Option<u64>,
    /// Every student's row, and what they were read for.
    rows: Vec<SubmissionRow>,
    rows_for: Option<ClassKey>,
    /// The read in progress.
    loading: Option<ClassKey>,
}

impl CanvasStatus {
    /// Puts `student`'s row on screen, keeping a change being prepared.
    fn show(&mut self, student: u64) {
        if self.student != Some(student) {
            self.student = Some(student);
            self.draft = None;
        }
        self.row = self.rows.iter().find(|r| r.student_id == student).cloned();
        if self.draft.is_none() {
            self.draft = self.row.as_ref().map(StatusDraft::new);
        }
    }
}

pub struct ReviewView {
    state: Entity<AppState>,
    loaded: Option<Loaded>,
    /// The student's Canvas status, and the change prepared for it.
    canvas: CanvasStatus,
    feedback: FeedbackFields,
    /// Criteria whose reasoning is flipped from its default (open when the
    /// criterion lost points, closed otherwise).
    expanded: BTreeSet<String>,
    /// Show the whole discussion instead of the student's entries.
    whole_thread: bool,
}

impl ReviewView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |view: &mut Self, state, cx| {
            view.keep_feedback(cx);
            if state.read(cx).reviewing.is_none() {
                // The next review reads Canvas and the class afresh.
                view.loaded = None;
                view.canvas = CanvasStatus::default();
            }
            cx.notify();
        })
        .detach();
        cx.on_app_quit(|view: &mut Self, cx| {
            view.save_typed(cx);
            async {}
        })
        .detach();
        Self {
            state,
            loaded: None,
            canvas: CanvasStatus::default(),
            feedback: FeedbackFields::default(),
            expanded: BTreeSet::new(),
            whole_thread: false,
        }
    }

    /// Opens the next (`1`) or previous (`-1`) student, while reviewing.
    pub fn step(&self, delta: isize, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        if self.state.read(cx).reviewing.is_none() {
            return;
        }
        let next = loaded
            .order
            .iter()
            .position(|id| *id == loaded.key.1)
            .and_then(|p| p.checked_add_signed(delta))
            .and_then(|p| loaded.order.get(p).copied());
        if next.is_some() {
            self.state.update(cx, |s, cx| s.review(next, cx));
        }
    }

    fn expanded_for(&self, c: &tata_service::CriterionGrade) -> bool {
        (c.points < c.max_points) != self.expanded.contains(&c.criterion)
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

    /// Shows the student's Canvas row, reading the class from Canvas once (and
    /// again when a status is set from inside the app).
    fn ensure_canvas(&mut self, cx: &mut Context<Self>) {
        let (student, class, service) = {
            let state = self.state.read(cx);
            let (Some(student), Some(assignment)) = (state.reviewing, state.selected_assignment())
            else {
                self.canvas = CanvasStatus::default();
                return;
            };
            (
                student,
                (assignment.course_id, assignment.id, state.canvas_revision),
                state.service.clone(),
            )
        };
        if self.canvas.rows_for == Some(class) || self.canvas.loading == Some(class) {
            if self.canvas.student != Some(student) {
                self.canvas.show(student);
            }
            return;
        }
        if self
            .canvas
            .rows_for
            .is_some_and(|(c, a, _)| (c, a) != (class.0, class.1))
        {
            self.canvas = CanvasStatus::default();
        }
        // A failed read waits for the next student before asking again.
        if self.canvas.error.is_some() && self.canvas.student == Some(student) {
            return;
        }
        self.canvas.error = None;
        let Some(service) = service else {
            self.canvas.show(student);
            self.canvas.error = Some("No workspace is open, so Canvas cannot be read.".to_owned());
            return;
        };
        let key = AssignmentKey {
            course_id: class.0,
            assignment_id: class.1,
        };
        self.canvas.loading = Some(class);
        // Paint the saved rows now; the Canvas answer replaces them below.
        if let Ok(Some(rows)) = service.submissions_cached(key) {
            self.canvas.rows = rows;
        }
        self.canvas.show(student);
        // An ungraded topic has no Canvas assignment to read.
        if self
            .state
            .read(cx)
            .selected_assignment()
            .is_some_and(|a| a.standalone)
        {
            self.canvas.loading = None;
            self.canvas.rows_for = Some(class);
            cx.notify();
            return;
        }
        cx.notify();
        run_io(
            cx,
            async move { service.submissions(key).await.map_err(|e| e.to_string()) },
            move |view: &mut Self, result, cx| {
                // Left, or another class was asked for since.
                if view.canvas.loading != Some(class) {
                    return;
                }
                view.canvas.loading = None;
                match result {
                    Ok(rows) => {
                        view.canvas.rows = rows;
                        view.canvas.rows_for = Some(class);
                        if let Some(student) = view.state.read(cx).reviewing {
                            view.canvas.show(student);
                        }
                    }
                    Err(e) => view.canvas.error = Some(e),
                }
                cx.notify();
            },
        );
    }

    /// A changed choice only replaces the plan; the armed flag drops so the
    /// write always takes two presses.
    fn replan(&mut self, status: Option<String>, days: Option<f64>, cx: &mut Context<Self>) {
        let Some(draft) = self.canvas.draft.as_mut() else {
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
            self.canvas.draft.as_ref().filter(|d| d.armed && !d.sending),
            self.state.read(cx).selected,
            self.state.read(cx).service.clone(),
        ) else {
            return;
        };
        let (student, (status, days)) = (draft.student, params_for(&draft.status, draft.days));
        let status = status.to_owned();
        let name = self
            .loaded
            .as_ref()
            .map_or_else(|| student.to_string(), |l| l.name.clone());
        if let Some(draft) = self.canvas.draft.as_mut() {
            draft.sending = true;
            draft.armed = false;
        }
        cx.notify();
        let (course_id, assignment_id) = key;
        run_io(
            cx,
            async move {
                service
                    .set_submission_status(
                        AssignmentKey {
                            course_id,
                            assignment_id,
                        },
                        student,
                        &status,
                        days,
                    )
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                // Another student may be on screen by now.
                let here = view.state.read(cx).selected == Some(key)
                    && view.canvas.student == Some(student);
                let change = match result {
                    Ok(change) => change,
                    Err(e) => {
                        match view.canvas.draft.as_mut().filter(|_| here) {
                            Some(draft) => {
                                draft.sending = false;
                                draft.outcome = Some(Err(e));
                            }
                            None => view.state.update(cx, |s, cx| {
                                s.fail(&format!("{name}: {e}"), cx);
                            }),
                        }
                        cx.notify();
                        return;
                    }
                };
                // The assignment page reads Canvas again on its next render.
                view.state.update(cx, |s, cx| {
                    s.canvas_revision += 1;
                    cx.notify();
                });
                let class = (
                    course_id,
                    assignment_id,
                    view.state.read(cx).canvas_revision,
                );
                if view
                    .canvas
                    .rows_for
                    .is_some_and(|(c, a, _)| (c, a) == (course_id, assignment_id))
                {
                    view.canvas.rows_for = Some(class);
                    if let Some(row) = view
                        .canvas
                        .rows
                        .iter_mut()
                        .find(|r| r.student_id == student)
                    {
                        row.clone_from(&change.after);
                    }
                }
                if here {
                    view.canvas.row = Some(change.after.clone());
                    if let Some(draft) = view.canvas.draft.as_mut() {
                        draft.sending = false;
                        draft.outcome = Some(Ok(change.after));
                    }
                }
                cx.notify();
            },
        );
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
    let submitters: BTreeSet<u64> = store
        .submissions(assignment.id)
        .ok()?
        .into_iter()
        .filter(|s| s.submitted_at.is_some())
        .map(|s| s.student_id)
        .collect();
    let discussion = matches!(
        assignment.source,
        tata_core::workspace::Source::Discussion { .. }
    );
    // Posting in a linked discussion counts, though Canvas shows no
    // submission on the assignment.
    let submitted = submitters.contains(&student_id)
        || (discussion
            && tata_core::discussion::has_entries(
                &assignment.raw_dir().join(student_id.to_string()),
            ));
    // The list the student was opened from, else the table's own order.
    let order: Vec<u64> = if state.review_order.contains(&student_id) {
        state.review_order.clone()
    } else {
        let mut all: Vec<_> = roster.iter().collect();
        all.sort_by_key(|s| (!submitters.contains(&s.id), s.display_name().to_owned()));
        all.iter().map(|s| s.id).collect()
    };
    let name = roster
        .iter()
        .find(|s| s.id == student_id)
        .map_or_else(|| student_id.to_string(), |s| s.display_name().to_owned());
    let markdown = if submitted {
        std::fs::read_to_string(assignment.processed_dir().join(format!("{student_id}.md")))
            .unwrap_or_else(|_| {
                "*This submission has not been converted yet. Run Convert first.*".to_owned()
            })
    } else {
        String::new()
    };
    let images_dir = assignment.screenshots_dir().join(student_id.to_string());
    let figures = tata_convert::figure_files(
        &assignment.raw_dir().join(student_id.to_string()),
        &images_dir,
    );
    // The page already names the assignment and the student: the document's
    // own "# Assignment: Student" title would only repeat them, in large type.
    let markdown = without_title(&markdown);
    let pieces = tata_convert::notebook::split_figures(markdown)
        .into_iter()
        .map(|p| match p {
            tata_convert::notebook::Piece::Text(t) => Piece::Text(t.to_owned().into()),
            tata_convert::notebook::Piece::Figure(n) => Piece::Figure(n, figures.get(&n).cloned()),
        })
        .collect();
    let mut pages: Vec<PathBuf> = std::fs::read_dir(&images_dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            !figures.values().any(|f| f == p)
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.rsplit_once("_p")
                        .is_some_and(|(stem, _)| tata_convert::is_page_render(n, stem))
                })
        })
        .collect();
    pages.sort_by_key(|p| {
        let name = p
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let (stem, n) = name.rsplit_once("_p").unwrap_or_default();
        (
            stem.to_owned(),
            n.trim_end_matches(".png")
                .parse::<u32>()
                .unwrap_or_default(),
        )
    });
    let visual = pipeline
        .workspace
        .settings(assignment)
        .is_ok_and(|s| s.processing.visual_evaluation);
    let service_key = AssignmentKey {
        course_id: assignment.course_id,
        assignment_id: assignment.id,
    };
    let grade = state
        .service
        .as_ref()
        .and_then(|service| service.grade(service_key, student_id).ok());
    let thread = state
        .service
        .as_ref()
        .filter(|_| discussion)
        .and_then(|service| {
            service
                .discussion_thread(service_key, Some(student_id))
                .ok()
        })
        .map(SharedString::from);
    Some(Loaded {
        key,
        name,
        submitted,
        pieces,
        pages,
        visual,
        grade,
        order,
        thread,
    })
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = Width::of(window);
        let stacked = width == Width::Compact;
        self.ensure_loaded(cx);
        self.ensure_canvas(cx);
        self.sync_fields(window, cx);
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
        // Sized from its own text (not `flex_1`, which starts it at zero) and
        // never below a readable floor: the buttons wrap before the name is
        // squeezed into a column of single letters.
        let name = div()
            .min_w(px(160.))
            .whitespace_normal()
            .text_size(theme.text_size(TextSize::Lg))
            .font_weight(FontWeight::SEMIBOLD)
            .child(loaded.name.clone());
        let score = Badge::new(total).tone(Tone::Accent);
        let again = {
            let state = self.state.clone();
            let running = self
                .state
                .read(cx)
                .selected_assignment()
                .is_some_and(|a| self.state.read(cx).is_running(a.id));
            Button::new("review-grade-again", "Grade again")
                .icon(IconName::RotateCcw)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .disabled(running)
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| {
                        if let Some(assignment) = s.selected_assignment().cloned() {
                            s.grade_again(&assignment, Some(student_id), cx);
                        }
                    });
                })
        };
        let reviewed = loaded.grade.as_ref().map(|g| {
            Button::new(
                "review-mark",
                if g.reviewed {
                    "Reviewed"
                } else {
                    "Mark reviewed"
                },
            )
            .icon(if g.reviewed {
                IconName::CircleCheck
            } else {
                IconName::Circle
            })
            .variant(if g.reviewed {
                ButtonVariant::Secondary
            } else {
                ButtonVariant::Ghost
            })
            .size(ControlSize::Sm)
            .on_click(cx.listener(|view, _, _, cx| view.toggle_reviewed(cx)))
        });
        let publish = {
            let state = self.state.clone();
            Button::new("review-publish", "Publish this student…")
                .icon(IconName::Upload)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .disabled(loaded.grade.is_none())
                .on_click(move |_, _, cx| {
                    state.update(cx, |s, cx| s.publish_one(student_id, cx));
                })
        };
        let count = |p: usize| Caption::new(format!("{} of {}", p + 1, loaded.order.len()));

        // Unless the window is wide, the nav takes its own row, so the name
        // keeps room.
        let header = if width < Width::Wide {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .px_6()
                .py_3()
                .border_b_1()
                .border_color(theme.colors.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(back)
                        .when_some(position, |row, p| row.child(count(p)))
                        .child(nav(
                            "review-prev",
                            "Previous",
                            IconName::ChevronLeft,
                            neighbor(-1),
                        ))
                        .child(nav(
                            "review-next",
                            "Next",
                            IconName::ChevronRight,
                            neighbor(1),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(name)
                        .child(score)
                        .children(reviewed)
                        .child(again)
                        .child(publish),
                )
        } else {
            div()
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
                        .flex_1()
                        .min_w_0()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(back)
                        .child(name)
                        .child(score)
                        .children(reviewed)
                        .child(again)
                        .child(publish),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .child(nav(
                            "review-prev",
                            "Previous",
                            IconName::ChevronLeft,
                            neighbor(-1),
                        ))
                        .when_some(position, |row, p| row.child(count(p)))
                        .child(nav(
                            "review-next",
                            "Next",
                            IconName::ChevronRight,
                            neighbor(1),
                        )),
                )
        };

        let panel_width = self.state.read(cx).panel_width;
        let panel_height = self.state.read(cx).panel_height;
        // The resize handle takes room from the body too; the panel gets the
        // rest.
        let handle = f32::from(cx.theme().handle_hit().to_pixels(window.rem_size()));
        let (resize, save) = (self.state.clone(), self.state.clone());
        let submission = div()
            .id("review-submission")
            .flex_1()
            .when(!stacked, |d| d.min_w(gpui_kit::px(320.)))
            .when(stacked, |d| d.min_h(gpui_kit::px(200.)))
            .when(!stacked, gpui_kit::Styled::min_h_0)
            .when(!stacked, gpui_kit::Styled::h_full)
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(loaded.thread.as_ref(), |d, _| {
                let whole = self.whole_thread;
                d.child(
                    div().flex().child(
                        SegmentedControl::new(
                            "review-thread",
                            if whole { "thread" } else { "entries" },
                        )
                        .segment("entries", "Their posts", None)
                        .segment("thread", "Thread", None)
                        .on_change(cx.listener(
                            |view, v: &SharedString, _, cx| {
                                view.whole_thread = v.as_ref() == "thread";
                                cx.notify();
                            },
                        )),
                    ),
                )
            })
            .map(
                |d| match loaded.thread.as_ref().filter(|_| self.whole_thread) {
                    Some(thread) => d.child(
                        MarkdownRenderer::new("review-thread-text", thread.clone())
                            .text_size(TextSize::Sm),
                    ),
                    None => d.children(submission_pieces(loaded, cx)),
                },
            );

        let criteria = div()
            .id("review-criteria")
            .map(|d| match width {
                // One column: the panel keeps the height dragged on its edge,
                // and gives way before the submission drops below 200 px.
                Width::Compact => d
                    .w_full()
                    .h(px(panel_height))
                    .flex_shrink(1.0)
                    .min_h_0()
                    .border_t_1(),
                // The panel gives way before the submission gets narrower
                // than 320 px (a wide saved panel in a smaller window).
                Width::Medium | Width::Wide => d
                    .w(px(panel_width))
                    .flex_shrink(1.0)
                    .min_w(px(crate::state::PANEL_WIDTH.0))
                    .h_full(),
            })
            .overflow_y_scroll()
            .border_color(theme.colors.border)
            .bg(theme.colors.surface)
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(criteria_panel(self, loaded, cx));

        let body = div().id("review-body").flex_1().min_h_0().flex();
        let body = if stacked {
            body.flex_col()
                .child(submission)
                .child(
                    resize_handle("panel-edge", Axis::Vertical, cx)
                        .on_drag(PanelDrag, |_, _, _, cx| cx.new(|_| EmptyView)),
                )
                .child(criteria)
                .on_drag_move::<PanelDrag>(move |event, _, cx| {
                    let bounds = event.bounds;
                    // The submission keeps at least 200 px below the handle.
                    let height = f32::from(bounds.bottom() - event.event.position.y)
                        .min(f32::from(bounds.size.height) - 200.0 - handle);
                    resize.update(cx, |s, cx| {
                        s.set_widths(None, None, Some(height), false, cx);
                    });
                })
        } else {
            body.child(submission)
                .child(
                    resize_handle("panel-edge", Axis::Horizontal, cx)
                        .on_drag(PanelDrag, |_, _, _, cx| cx.new(|_| EmptyView)),
                )
                .child(criteria)
                .on_drag_move::<PanelDrag>(move |event, _, cx| {
                    let bounds = event.bounds;
                    // The submission keeps at least 320 px beside the handle.
                    let width = f32::from(bounds.right() - event.event.position.x)
                        .min(f32::from(bounds.size.width) - 320.0 - handle);
                    resize.update(cx, |s, cx| s.set_widths(None, Some(width), None, false, cx));
                })
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            // Released anywhere in the view, not just over the body.
            .on_drop::<PanelDrag>(move |_, _, cx| {
                save.update(cx, |s, cx| s.set_widths(None, None, None, true, cx));
            })
            .into_any_element()
    }
}

/// The submission's text with its figures in place, then any page renders.
fn submission_pieces(loaded: &Loaded, cx: &App) -> Vec<gpui_kit::AnyElement> {
    if !loaded.submitted {
        let (title, body) = if loaded.thread.is_some() {
            (
                "This student has not posted in the discussion",
                "There is nothing of theirs to review; the whole thread shows what others \
                 wrote. Their Canvas status can still be set.",
            )
        } else {
            (
                "This student has not submitted on Canvas",
                "There is no work to review. Their Canvas status can still be set.",
            )
        };
        return vec![
            EmptyState::new("not-submitted", IconName::Inbox, title)
                .body(body)
                .into_any_element(),
        ];
    }
    let theme = cx.theme();
    let seen = if loaded.visual {
        (IconName::Eye, "sent to the model")
    } else {
        (
            IconName::EyeOff,
            "not sent: visual grading is off, so the model sees only a placeholder",
        )
    };
    let picture = |id: SharedString, path: &PathBuf, caption: String| {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(theme.radius(Radius::Md))
            .border_1()
            .border_color(theme.colors.border)
            .bg(theme.colors.surface)
            .child(
                gpui_kit::StyledImage::object_fit(
                    gpui_kit::img(path.clone()),
                    gpui_kit::ObjectFit::Contain,
                )
                .id(id)
                .max_w_full()
                .max_h(gpui_kit::px(560.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(theme.colors.fg_subtle)
                    .child(Icon::new(seen.0).size(IconSize::Xs))
                    .child(div().flex_1().min_w_0().child(caption)),
            )
            .into_any_element()
    };
    let mut out = Vec::new();
    for (i, piece) in loaded.pieces.iter().enumerate() {
        match piece {
            Piece::Text(text) => out.push(
                MarkdownRenderer::new(SharedString::from(format!("submission-{i}")), text.clone())
                    .text_size(TextSize::Sm)
                    .into_any_element(),
            ),
            Piece::Figure(n, Some(path)) => out.push(picture(
                SharedString::from(format!("figure-{i}")),
                path,
                format!("Figure {n} · {}", seen.1),
            )),
            Piece::Figure(n, None) => out.push(
                tag(
                    IconName::ImageOff,
                    format!("Figure {n} (image not found; convert again)"),
                    Tone::Warning,
                    cx,
                )
                .into_any_element(),
            ),
        }
    }
    if !loaded.pages.is_empty() {
        out.push(
            div()
                .pt_4()
                .child(label(
                    IconName::FileImage,
                    format!("Rendered pages ({})", loaded.pages.len()),
                    cx,
                ))
                .into_any_element(),
        );
        for (i, page) in loaded.pages.iter().enumerate() {
            out.push(picture(
                SharedString::from(format!("page-{i}")),
                page,
                format!("Page image {} · {}", i + 1, seen.1),
            ));
        }
    }
    out
}

/// Feedback fields for the student on screen, one per criterion.
#[derive(Default)]
struct FeedbackFields {
    /// `(course, assignment, student)` the fields belong to.
    student: Option<(u64, u64, u64)>,
    /// Criterion → (field, the stored feedback it was last filled with).
    fields: BTreeMap<String, (Entity<TextInput>, String)>,
}

/// `(course, assignment, student)` being reviewed.
fn open_student(state: &AppState) -> Option<(u64, u64, u64)> {
    let (course, assignment) = state.selected?;
    Some((course, assignment, state.reviewing?))
}

impl ReviewView {
    /// Saves what was typed for a student once they are no longer on screen,
    /// so moving on never loses it.
    fn keep_feedback(&mut self, cx: &mut Context<Self>) {
        if self.feedback.student.is_none()
            || self.feedback.student == open_student(self.state.read(cx))
        {
            return;
        }
        let name = self.loaded.as_ref().map(|l| l.name.clone());
        let saved = self.save_typed(cx);
        self.feedback = FeedbackFields::default();
        if saved > 0 {
            self.state.update(cx, |s, cx| {
                s.toast(
                    Toast::new(name.map_or_else(
                        || "Feedback saved".to_owned(),
                        |name| format!("Feedback saved for {name}"),
                    ))
                    .severity(Severity::Success),
                    cx,
                );
            });
        }
    }

    /// Saves every edited feedback field; returns how many were saved.
    fn save_typed(&mut self, cx: &mut Context<Self>) -> usize {
        let Some((course_id, assignment_id, student)) = self.feedback.student else {
            return 0;
        };
        let key = AssignmentKey {
            course_id,
            assignment_id,
        };
        let mut saved = 0;
        for (criterion, (field, stored)) in &mut self.feedback.fields {
            let typed = field.read(cx).text().trim().to_owned();
            if typed == stored.trim() {
                continue;
            }
            stored.clone_from(&typed);
            if self.state.update(cx, |s, cx| {
                s.set_feedback(key, student, criterion, typed, cx)
            }) {
                saved += 1;
            }
        }
        saved
    }

    /// Marks the student on screen reviewed, or not. Saves what was typed
    /// first: it is part of what was reviewed.
    pub fn toggle_reviewed(&mut self, cx: &mut Context<Self>) {
        let Some((course_id, assignment_id, student)) = open_student(self.state.read(cx)) else {
            return;
        };
        let Some(grade) = self.loaded.as_ref().and_then(|l| l.grade.as_ref()) else {
            return;
        };
        let reviewed = !grade.reviewed;
        self.save_typed(cx);
        let key = AssignmentKey {
            course_id,
            assignment_id,
        };
        self.state
            .update(cx, |s, cx| s.set_reviewed(key, student, reviewed, cx));
    }

    /// Creates the feedback fields for a newly opened student, and refills
    /// untouched fields when the stored feedback changes (another window,
    /// the CLI, or an agent).
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else {
            self.feedback = FeedbackFields::default();
            return;
        };
        let student = open_student(self.state.read(cx));
        if self.feedback.student != student {
            self.feedback = FeedbackFields {
                student,
                fields: BTreeMap::new(),
            };
            self.expanded.clear();
        }
        let Some(grade) = loaded.grade.clone() else {
            return;
        };
        for c in &grade.criteria {
            let stored = c.feedback.clone().unwrap_or_default();
            if let Some((field, baseline)) = self.feedback.fields.get_mut(&c.criterion) {
                if *baseline != stored {
                    if field.read(cx).text() == baseline.as_str() {
                        let text = stored.clone();
                        field.update(cx, |f, cx| f.set_text(text, cx));
                    }
                    *baseline = stored;
                }
                continue;
            }
            let text = stored.clone();
            let field = cx.new(|cx| {
                let mut input = TextInput::new(window, cx)
                    .multi_line(2, 10)
                    .placeholder("No feedback for this criterion");
                input.set_text(text, cx);
                input
            });
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            self.feedback
                .fields
                .insert(c.criterion.clone(), (field, stored));
        }
    }
}

fn criteria_panel(
    view: &ReviewView,
    loaded: &Loaded,
    cx: &Context<ReviewView>,
) -> gpui_kit::AnyElement {
    let status = status_card(view, loaded, cx);
    let Some(grade) = &loaded.grade else {
        return div()
            .flex()
            .flex_col()
            .gap_3()
            .child(status)
            .child(
                EmptyState::new("not-graded", IconName::Hourglass, "Not graded yet").body(
                    if loaded.submitted {
                        "Run Grade for this assignment, then come back to review."
                    } else {
                        "Grading runs on submitted work, so there is nothing to grade here yet."
                    },
                ),
            )
            .into_any_element();
    };
    let state = &view.state;
    let Some((course_id, assignment_id, student_id)) = open_student(state.read(cx)) else {
        return status;
    };
    let key = AssignmentKey {
        course_id,
        assignment_id,
    };
    let mut column = div().flex().flex_col().gap_3().child(status);
    for c in &grade.criteria {
        // Ratings, highest first; the model's own choice carries a robot.
        let mut levels = div().flex().flex_wrap().gap_1();
        let overridden = !c.rating.eq_ignore_ascii_case(&c.model_rating);
        for (index, level) in c.levels.iter().enumerate() {
            let chosen = level.eq_ignore_ascii_case(&c.rating);
            let models = level.eq_ignore_ascii_case(&c.model_rating);
            let state = state.clone();
            let criterion = c.criterion.clone();
            let value = level.clone();
            let icon = if models && overridden {
                Some(IconName::Bot)
            } else if chosen {
                Some(IconName::Check)
            } else {
                None
            };
            levels = levels.child(
                rating_chip(
                    SharedString::from(format!("rate-{}-{level}", c.criterion)),
                    level.clone(),
                    level_tone(index, c.levels.len()),
                    chosen,
                    icon,
                    cx,
                )
                .on_click(move |_, _, cx| {
                    let value = value.clone();
                    state.update(cx, |s, cx| {
                        s.set_rating(key, student_id, &criterion, value, cx);
                    });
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

        // Feedback: editable, saved as the TA's version.
        let stored = c.feedback.clone().unwrap_or_default();
        let field = view
            .feedback
            .fields
            .get(&c.criterion)
            .map(|(f, _)| f.clone());
        let typed = field
            .as_ref()
            .map_or_else(String::new, |f| f.read(cx).text().to_owned());
        let dirty = field.is_some() && typed.trim() != stored.trim();
        let feedback_edited =
            c.feedback.as_deref().map(str::trim) != c.model_feedback.as_deref().map(str::trim);
        let mut feedback_actions = div().flex().flex_wrap().gap_1();
        if let Some(field) = field.clone().filter(|_| dirty) {
            let save = state.clone();
            let criterion = c.criterion.clone();
            feedback_actions = feedback_actions.child(
                Button::new(
                    SharedString::from(format!("save-fb-{}", c.criterion)),
                    "Save feedback",
                )
                .icon(IconName::Save)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let text = field.read(cx).text().trim().to_owned();
                    save.update(cx, |s, cx| {
                        s.set_feedback(key, student_id, &criterion, text, cx);
                    });
                }),
            );
            let undo = field_clone_for_reset(c, view);
            if let Some((field, stored)) = undo {
                feedback_actions = feedback_actions.child(
                    Button::new(
                        SharedString::from(format!("undo-fb-{}", c.criterion)),
                        "Discard",
                    )
                    .icon(IconName::Undo2)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, _, cx| {
                        let text = stored.clone();
                        field.update(cx, |f, cx| f.set_text(text, cx));
                    }),
                );
            }
        }
        if feedback_edited && !dirty {
            let restore = state.clone();
            let criterion = c.criterion.clone();
            let model = c.model_feedback.clone().unwrap_or_default();
            feedback_actions = feedback_actions.child(
                Button::new(
                    SharedString::from(format!("restore-fb-{}", c.criterion)),
                    "Use the model's feedback",
                )
                .icon(IconName::RotateCcw)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let text = model.clone();
                    restore.update(cx, |s, cx| {
                        s.set_feedback(key, student_id, &criterion, text, cx);
                    });
                }),
            );
        }

        let expanded = view.expanded_for(c);
        let toggle = cx.listener({
            let criterion = c.criterion.clone();
            move |view: &mut ReviewView, _: &gpui_kit::ClickEvent, _, cx| {
                // `expanded` holds the criteria flipped from their default.
                if !view.expanded.remove(&criterion) {
                    view.expanded.insert(criterion.clone());
                }
                cx.notify();
            }
        });
        let reasoning = c
            .model_reasoning
            .as_deref()
            .map(tata_llm::reasoning::Reasoning::parse);
        let theme = cx.theme();

        let mut card = div()
            .flex()
            .flex_col()
            .gap_3()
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
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(theme.text_size(TextSize::Sm))
                            .child(c.name.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap_1()
                            .when_some(edited_via, |d, label| {
                                d.child(tag(IconName::PenLine, label, Tone::Accent, cx))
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
            .child(label(IconName::Gauge, "Rating", cx))
            .child(levels)
            .when_some(c.each.clone(), |d, how| d.child(item_ratings(c, &how, cx)))
            .child(label(
                IconName::MessageSquare,
                "Feedback to the student",
                cx,
            ))
            .when_some(field, |d, field| {
                d.child(Input::new(&field).size(ControlSize::Sm))
            })
            .child(feedback_actions);

        if let Some(r) = reasoning {
            let header = div()
                .id(SharedString::from(format!("cot-toggle-{}", c.criterion)))
                .pressable(
                    gpui_kit::Role::Button,
                    format!("Model's reasoning for {}", c.criterion),
                    cx,
                )
                .aria_expanded(expanded)
                .border_1()
                .border_color(gpui_kit::transparent_black())
                .flex()
                .items_center()
                .gap_1p5()
                .cursor_pointer()
                .text_size(theme.text_size(TextSize::Xs))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.colors.fg_muted)
                .hover(|s| s.text_color(theme.colors.fg))
                .on_click(toggle)
                .child(
                    Icon::new(if expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(IconSize::Sm),
                )
                .child(Icon::new(IconName::Bot).size(IconSize::Sm))
                .child("Model's reasoning");
            card = card.child(div().pt_1().border_t_1().border_color(theme.colors.border));
            card = card.child(header);
            if expanded {
                let id = &c.criterion;
                let md = |key: &str, text: String| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(cx.theme().colors.fg_muted)
                        .child(
                            MarkdownRenderer::new(
                                SharedString::from(format!("cot-{key}-{id}")),
                                SharedString::from(text),
                            )
                            .text_size(TextSize::Xs),
                        )
                };
                let section = |icon, title: &'static str| {
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(label(icon, title, cx))
                };
                let mut parts = div().flex().flex_col().gap_3().pl_2();
                if let Some(text) = r.preamble {
                    parts = parts.child(section(IconName::Info, "Notes").child(md("pre", text)));
                }
                let d = r.differences;
                if !d.is_empty() {
                    let mut list = section(IconName::MessageSquareDiff, "Differences");
                    if let Some(text) = d.intro {
                        list = list.child(md("intro", text));
                    }
                    for (n, item) in d.items.into_iter().enumerate() {
                        list = list.child(difference_row(item, &format!("cot-item{n}-{id}"), cx));
                    }
                    if let Some(text) = d.outro {
                        list = list.child(md("outro", text));
                    }
                    parts = parts.child(list);
                }
                if let Some(text) = r.rating {
                    parts = parts
                        .child(section(IconName::Target, "Why this rating").child(md("why", text)));
                }
                // The drafted feedback only when it did not become the
                // feedback.
                if let Some(text) = r.feedback.filter(|_| c.model_feedback.is_none()) {
                    parts = parts.child(
                        section(IconName::Lightbulb, "Model's note").child(md("note", text)),
                    );
                }
                card = card.child(parts);
            }
        }
        column = column.child(card);
    }
    column.into_any_element()
}

/// One difference: an icon colored by its kind, then the text.
fn difference_row(item: tata_llm::reasoning::Difference, id: &str, cx: &App) -> impl IntoElement {
    use tata_llm::reasoning::DiffKind;
    let theme = cx.theme();
    if item.kind == Some(DiffKind::Heading) {
        return div()
            .pt_1()
            .text_size(theme.text_size(TextSize::Xs))
            .font_weight(FontWeight::SEMIBOLD)
            .child(item.text)
            .into_any_element();
    }
    let (icon, color) = match item.kind {
        Some(DiffKind::Met) => (IconName::CircleCheck, tone_colors(Tone::Success, cx).1),
        Some(DiffKind::Cosmetic) => (IconName::Brush, theme.colors.fg_subtle),
        Some(DiffKind::Functional) => (IconName::TriangleAlert, tone_colors(Tone::Warning, cx).1),
        Some(DiffKind::Missing) => (IconName::CircleX, tone_colors(Tone::Danger, cx).1),
        Some(DiffKind::Heading) | None => (IconName::Dot, theme.colors.fg_subtle),
    };
    div()
        .flex()
        .items_start()
        .gap_1p5()
        .child(
            div()
                .pt_0p5()
                .child(Icon::new(icon).size(IconSize::Sm).color(color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(theme.colors.fg_muted)
                .child(
                    MarkdownRenderer::new(
                        SharedString::from(id.to_owned()),
                        SharedString::from(item.text),
                    )
                    .text_size(TextSize::Xs),
                ),
        )
        .into_any_element()
}

/// The field and the stored text to put back with Discard.
fn field_clone_for_reset(
    c: &tata_service::CriterionGrade,
    view: &ReviewView,
) -> Option<(Entity<TextInput>, String)> {
    view.feedback
        .fields
        .get(&c.criterion)
        .map(|(f, _)| (f.clone(), c.feedback.clone().unwrap_or_default()))
}

/// The text after a leading `# ` title line, if there is one.
fn without_title(markdown: &str) -> &str {
    let trimmed = markdown.trim_start();
    if trimmed.starts_with("# ") {
        trimmed.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        markdown
    }
}

/// The student's Canvas status, and the change being prepared for it.
fn status_card(
    view: &ReviewView,
    loaded: &Loaded,
    cx: &Context<ReviewView>,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let canvas = &view.canvas;
    let card = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .child(label(IconName::Clock, "Canvas status", cx));
    let Some(draft) = canvas.draft.as_ref() else {
        let note = if canvas.loading.is_some() {
            "Reading Canvas…".to_owned()
        } else if let Some(e) = &canvas.error {
            e.clone()
        } else {
            "This student has no row on Canvas.".to_owned()
        };
        return card
            .child(Caption::new(note))
            .child(
                Button::new("late-arm", "Set on Canvas…")
                    .icon(IconName::Upload)
                    .variant(ButtonVariant::Secondary)
                    .disabled(true),
            )
            .into_any_element();
    };
    let before = canvas.row.as_ref();
    let this = cx.entity().downgrade();
    let select = Select::new(
        "late-status",
        STATUSES
            .iter()
            .map(|(value, label)| Choice::new(*value, *label)),
    )
    .selected(draft.status.clone())
    .on_change({
        let this = this.clone();
        move |value: &SharedString, _, cx: &mut App| {
            let status = value.to_string();
            let _ = this.update(cx, |view: &mut ReviewView, cx| {
                view.replan(Some(status), None, cx);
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
                let _ = this.update(cx, |view: &mut ReviewView, cx| {
                    view.replan(None, Some(days), cx);
                });
            }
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
                    format!(
                        "Confirm: set {} to {}",
                        loaded.name,
                        status_words(&draft.status, days_to_seconds(draft.days))
                    ),
                )
                .icon(IconName::Send)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = confirm.update(cx, |view: &mut ReviewView, cx| {
                        view.confirm_status(cx);
                    });
                }),
            )
            .child(
                Button::new("late-cancel", "Cancel")
                    .icon(IconName::X)
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, _, cx| {
                        let _ = cancel.update(cx, |view: &mut ReviewView, cx| {
                            view.replan(None, None, cx);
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
                        let _ = arm.update(cx, |view: &mut ReviewView, cx| {
                            if let Some(draft) = view.canvas.draft.as_mut() {
                                draft.armed = true;
                                draft.outcome = None;
                            }
                            cx.notify();
                        });
                    }),
            )
            .into_any_element()
    };

    // Said only when it adds something: the picker already shows the status.
    let plan = before.map_or_else(
        || "This student has no row on Canvas.".to_owned(),
        |before| preview(before, &draft.status, draft.days),
    );
    let plan = (!plan.ends_with("(no change)")).then_some(plan);
    let outcome = match &draft.outcome {
        None => None,
        Some(Ok(after)) => Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(Badge::new("Canvas verified").tone(Tone::Success))
                .child(Caption::new(outcome_words(after)))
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
    let current = before.map_or_else(
        || div().child("No Canvas row"),
        |before| status_tag(&before.status, before.seconds_late, cx),
    );

    card.child(
        div()
            .flex()
            .flex_wrap()
            .items_end()
            .gap_4()
            .child(current)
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
    .when_some(plan, |card, plan| {
        card.child(
            div()
                .text_size(theme.text_size(TextSize::Sm))
                .text_color(theme.colors.fg_muted)
                .child(plan),
        )
    })
    .child(buttons)
    .children(outcome)
    .into_any_element()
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

/// A status as a TA says it: "On time", "Late by 12 h".
fn status_words(status: &str, seconds: Option<u64>) -> String {
    let name = status_look(status).2;
    match seconds.and_then(|s| i64::try_from(s).ok()) {
        Some(s) if status == "late" && s > 0 => format!("{name} by {}", short_duration(s)),
        _ => name.to_owned(),
    }
}

/// The planned change in words: "On time → Late by 12 h".
fn preview(before: &SubmissionRow, status: &str, days: f64) -> String {
    let now = status_words(&before.status, u64::try_from(before.seconds_late).ok());
    let then = status_words(status, days_to_seconds(days));
    if now == then {
        format!("{now} (no change)")
    } else {
        format!("{now} → {then}")
    }
}

/// What Canvas answered: "Late by 12 h · 2.0 points deducted · final 78.0".
fn outcome_words(after: &SubmissionRow) -> String {
    let mut parts = vec![status_words(
        &after.status,
        u64::try_from(after.seconds_late).ok(),
    )];
    if after.points_deducted > 0.0 {
        parts.push(format!("{:.1} points deducted", after.points_deducted));
    }
    if after.final_score.is_some() {
        parts.push(format!("final {}", points(after.final_score)));
    }
    parts.join(" · ")
}

/// The ratings a criterion's items got one by one, and how they combine
/// into the rating above.
fn item_ratings(c: &tata_service::CriterionGrade, how: &str, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let mut list = div()
        .flex()
        .flex_col()
        .gap_0p5()
        .text_size(theme.text_size(TextSize::Xs))
        .text_color(theme.colors.fg_muted)
        .child(format!("Rated one by one; the rating is {how}."));
    if c.items.is_empty() {
        list = list.child("The model found none to rate.");
    }
    for item in &c.items {
        list = list.child(
            div()
                .flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().child(item.item.clone()))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.colors.fg)
                        .child(item.rating.clone()),
                ),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::widgets::status_look;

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
    fn the_preview_counts_days_only_for_late() {
        let before = row("none", 0, 0.0);
        assert_eq!(preview(&before, "late", 0.5), "On time → Late by 12 h");
        assert_eq!(preview(&before, "excused", 0.5), "On time → Excused");
        assert_eq!(preview(&before, "none", 0.5), "On time (no change)");
    }

    #[test]
    fn the_outcome_leaves_out_what_is_nothing() {
        let late = row("late", 43_200, 2.0);
        assert_eq!(
            outcome_words(&late),
            "Late by 12 h · 2.0 points deducted · final 78.0"
        );
        let mut excused = row("excused", 0, 0.0);
        excused.final_score = None;
        assert_eq!(outcome_words(&excused), "Excused");
    }

    #[test]
    fn the_draft_starts_on_the_stepper_grid() {
        let late = StatusDraft::new(&row("late", 90_000, 1.0));
        assert_eq!(late.status, "late");
        assert_eq!(late.days, 1.0);
        let unknown = StatusDraft::new(&row("weird", 0, 0.0));
        assert_eq!(unknown.status, "none");
        assert_eq!(unknown.days, 0.0);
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
}
