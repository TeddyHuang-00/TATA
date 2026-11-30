//! Reviewing one student's grade: their submission on the left, each
//! criterion on the right with a one-click rating override.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    feedback::EmptyState,
    forms::{Input, TextInput},
    layout::resize_handle,
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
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

use crate::{
    state::AppState,
    views::{
        layout::Width,
        widgets::{label, level_tone, rating_chip, tag, tone_colors},
    },
};

/// Everything shown for one student, loaded when the selection changes.
struct Loaded {
    key: (u64, u64, u64),
    name: String,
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
}

/// Part of a submission as shown.
enum Piece {
    Text(SharedString),
    /// Figure number and its saved image, when found.
    Figure(usize, Option<PathBuf>),
}

/// Dragging the edge between the submission and the grading panel.
struct PanelDrag;

pub struct ReviewView {
    state: Entity<AppState>,
    loaded: Option<Loaded>,
    feedback: FeedbackFields,
    /// Criteria whose reasoning is flipped from its default (open when the
    /// criterion lost points, closed otherwise).
    expanded: BTreeSet<String>,
}

impl ReviewView {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            loaded: None,
            feedback: FeedbackFields::default(),
            expanded: BTreeSet::new(),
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
    let images_dir = assignment.screenshots_dir().join(student_id.to_string());
    let figures = tata_convert::figure_files(
        &assignment.raw_dir().join(student_id.to_string()),
        &images_dir,
    );
    let pieces = tata_convert::notebook::split_figures(&markdown)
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
        pieces,
        pages,
        visual,
        grade,
        order: order.iter().map(|s| s.id).collect(),
    })
}

impl Render for ReviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = Width::of(window);
        self.ensure_loaded(cx);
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
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap_3()
                    .child(back)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(loaded.name.clone()),
                    )
                    .child(Badge::new(total).tone(Tone::Accent)),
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
            .when(!stacked, |d| d.min_w(gpui_kit::px(320.)))
            .min_h_0()
            .when(!stacked, gpui_kit::Styled::h_full)
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .flex()
            .flex_col()
            .gap_2()
            .children(submission_pieces(loaded, cx));

        let criteria = div()
            .id("review-criteria")
            .map(|d| match width {
                // One column: the criteria share the height with the text.
                Width::Compact => d.w_full().flex_1().min_h_0().border_t_1(),
                // The panel gives way before the submission gets narrower
                // than 320 px (a wide saved panel in a smaller window).
                Width::Medium | Width::Wide => d
                    .w(gpui_kit::px(panel_width))
                    .flex_shrink(1.0)
                    .min_w(gpui_kit::px(crate::state::PANEL_WIDTH.0))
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

/// The submission's text with its figures in place, then any page renders.
fn submission_pieces(loaded: &Loaded, cx: &App) -> Vec<gpui_kit::AnyElement> {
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
    /// `(assignment, student)` the fields belong to.
    student: Option<(u64, u64)>,
    /// Criterion → (field, the stored feedback it was last filled with).
    fields: BTreeMap<String, (Entity<TextInput>, String)>,
}

impl ReviewView {
    /// Creates the feedback fields for a newly opened student, and refills
    /// untouched fields when the stored feedback changes (another window,
    /// the CLI, or an agent).
    fn sync_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else {
            self.feedback = FeedbackFields::default();
            return;
        };
        let student = Some((loaded.key.0, loaded.key.1));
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
    let Some(grade) = &loaded.grade else {
        return EmptyState::new("not-graded", IconName::Hourglass, "Not graded yet")
            .body("Run Grade for this assignment, then come back to review.")
            .into_any_element();
    };
    let state = &view.state;
    let student_id = loaded.key.1;
    let mut column = div().flex().flex_col().gap_3();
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
                    save.update(cx, |s, cx| s.set_feedback(student_id, &criterion, text, cx));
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
                    restore.update(cx, |s, cx| s.set_feedback(student_id, &criterion, text, cx));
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
