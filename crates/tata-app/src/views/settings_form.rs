//! Grading and similarity settings as a form, at one level: workspace
//! defaults, a course, or an assignment. Each field shows the value in
//! effect; a value set at this level (not inherited) can be reset to what the
//! level above gives.

use ely_core::{
    buttons::{Button, ButtonVariant, ConfirmButton, ConfirmMode},
    forms::{Choice, Input, InputEvent, MultiSelect, Select, Slider, Stepper, Switch, TextInput},
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, FontWeight, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::FluentBuilder, px,
};
use tata_core::{
    edit::{Array, TomlFile},
    settings::Settings,
    workspace::{LibraryKind, Workspace},
};

use crate::state::{AppState, RenameTarget};

/// Which settings file the form edits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    Workspace,
    Course(u64),
    Assignment(u64, u64),
}

/// The form's sections; Settings shows them on separate pages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    Grading,
    Similarity,
    Both,
}

pub struct SettingsForm {
    state: Entity<AppState>,
    level: Level,
    part: Part,
    extensions: Option<Entity<TextInput>>,
    error: Option<String>,
}

/// What the form needs to know about its level.
struct Context2 {
    path: std::path::PathBuf,
    effective: Settings,
    parent: Settings,
    file: Option<TomlFile>,
    library: Workspace,
}

impl SettingsForm {
    pub fn new(state: Entity<AppState>, level: Level, part: Part, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            level,
            part,
            extensions: None,
            error: None,
        }
    }

    pub fn set_level(&mut self, level: Level, cx: &mut Context<Self>) {
        if self.level != level {
            self.level = level;
            self.extensions = None;
            cx.notify();
        }
    }

    fn resolve(&self, cx: &App) -> Option<Context2> {
        let ws = self.state.read(cx).pipeline.as_ref()?.workspace.clone();
        let (path, effective, parent) = match self.level {
            Level::Workspace => (
                ws.config_path(),
                ws.default_settings().ok()?,
                Settings::default(),
            ),
            Level::Course(id) => {
                let course = ws.course(id).ok()?;
                (
                    course.config_path(),
                    ws.course_settings(&course).ok()?,
                    ws.default_settings().ok()?,
                )
            }
            Level::Assignment(course_id, id) => {
                let course = ws.course(course_id).ok()?;
                let assignment = ws
                    .assignments(&course)
                    .ok()?
                    .into_iter()
                    .find(|a| a.id == id)?;
                (
                    assignment.config_path(),
                    ws.settings(&assignment).ok()?,
                    ws.course_settings(&course).ok()?,
                )
            }
        };
        Some(Context2 {
            file: TomlFile::open(&path).ok(),
            path,
            effective,
            parent,
            library: ws,
        })
    }

    /// Writes `section.key` at this level (or removes it with `None`).
    fn write(
        &mut self,
        section: &str,
        key: &str,
        value: Option<tata_core::edit::Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(c) = self.resolve(cx) else { return };
        let result = TomlFile::open(&c.path).and_then(|mut file| {
            match value {
                Some(v) => file.set(section, key, v)?,
                None => {
                    file.remove(section, key);
                }
            }
            file.save()
        });
        self.error = result.err().map(|e| e.to_string());
        self.state.update(cx, |s, cx| {
            s.revision += 1;
            cx.notify();
        });
    }
}

/// Adapts a handler for controls that pass their value by value (switches,
/// steppers, sliders); `cx.listener` only adapts references.
fn by_value<T: 'static>(
    cx: &Context<SettingsForm>,
    f: impl Fn(&mut SettingsForm, T, &mut Context<SettingsForm>) + 'static,
) -> impl Fn(T, &mut Window, &mut App) + 'static {
    let this = cx.entity().downgrade();
    move |value, _, cx| {
        let _ = this.update(cx, |form, cx| f(form, value, cx));
    }
}

/// A labelled field with an explanation and, when set at this level, a reset.
fn row(
    title: &'static str,
    help: &'static str,
    control: AnyElement,
    reset: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_4()
        .py_3()
        .border_b_1()
        .border_color(theme.colors.border)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .min_w(px(220.))
                .flex_1()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(Caption::new(help)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(260.)).child(control))
                .children(reset),
        )
}

/// Takes the course or assignment out of TATA.
fn remove_row(state: &Entity<AppState>, target: RenameTarget, cx: &App) -> impl IntoElement {
    let state = state.clone();
    let (title, help) = match target {
        RenameTarget::Course(_) => (
            "Remove this course",
            "Takes the course and its assignments out of TATA. Canvas is not touched; importing \
             them again brings them back, grades included.",
        ),
        RenameTarget::Assignment(..) => (
            "Remove this assignment",
            "Takes it out of TATA. Canvas is not touched; importing it again brings it back, \
             grades included.",
        ),
    };
    let button = ConfirmButton::new(
        SharedString::from(format!("remove-{target:?}")),
        "Remove",
        ConfirmMode::Twice,
    )
    .armed_label("Click again to remove")
    .size(ControlSize::Sm)
    .on_confirm(move |_, cx| state.update(cx, |s, cx| s.remove(target, cx)));
    row(title, help, button.into_any_element(), None, cx)
}

impl SettingsForm {
    /// Options about handed-in files (page images, web pages, code types)
    /// make sense course-wide, and for an assignment only when students hand
    /// files in: not for a discussion or a quiz.
    fn shows_files(&self, cx: &App) -> bool {
        let Level::Assignment(course_id, assignment_id) = self.level else {
            return true;
        };
        self.state
            .read(cx)
            .courses
            .iter()
            .filter(|n| n.course.id == course_id)
            .flat_map(|n| &n.assignments)
            .any(|a| {
                a.id == assignment_id
                    && matches!(a.source, tata_core::workspace::Source::Submission)
            })
    }

    /// Discussion requirements make sense course-wide, and for an
    /// assignment only when it grades a discussion.
    fn shows_discussions(&self, cx: &App) -> bool {
        let Level::Assignment(course_id, assignment_id) = self.level else {
            return true;
        };
        self.state
            .read(cx)
            .courses
            .iter()
            .filter(|n| n.course.id == course_id)
            .flat_map(|n| &n.assignments)
            .any(|a| {
                a.id == assignment_id
                    && matches!(a.source, tata_core::workspace::Source::Discussion { .. })
            })
    }
}

fn section(title: &'static str, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .pt_4()
        .text_size(theme.text_size(TextSize::Sm))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.colors.fg_muted)
        .child(title)
}

impl Render for SettingsForm {
    #[allow(clippy::too_many_lines)]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(c) = self.resolve(cx) else {
            return div()
                .child(Caption::new("Open a workspace first."))
                .into_any_element();
        };
        let here = |section: &str, key: &str| {
            self.level != Level::Workspace
                && c.file
                    .as_ref()
                    .is_some_and(|f| f.get(section, key).is_some())
        };
        let reset = |id: &'static str,
                     section: &'static str,
                     key: &'static str,
                     shown: String,
                     cx: &mut Context<Self>| {
            Button::new(id, format!("Use default ({shown})"))
                .icon(ely_core::primitives::IconName::RotateCcw)
                .variant(ButtonVariant::Ghost)
                .size(ControlSize::Sm)
                .on_click(cx.listener(move |form, _, _, cx| form.write(section, key, None, cx)))
                .into_any_element()
        };
        let e = &c.effective;
        let p = &c.parent;
        let mut column = div().flex().flex_col();

        if matches!(self.part, Part::Grading | Part::Both) {
            column = column.child(section("Grading", cx));
            // Model.
            let providers = c
                .library
                .library_names(LibraryKind::Provider)
                .unwrap_or_default();
            let mut model = Select::new(
                "set-provider",
                providers.iter().map(|n| Choice::new(n.clone(), n.clone())),
            )
            .label("Model")
            .placeholder("Choose a model…")
            .disabled(providers.is_empty())
            .on_change(cx.listener(|form, v: &SharedString, _, cx| {
                form.write("grading", "provider", Some(v.as_ref().into()), cx);
            }));
            if let Some(current) = &e.grading.provider {
                model = model.selected(current.clone());
            }
            column = column.child(row(
                "Model",
                "The language model that grades submissions.",
                model.into_any_element(),
                here("grading", "provider").then(|| {
                    let shown = p
                        .grading
                        .provider
                        .clone()
                        .unwrap_or_else(|| "none".to_owned());
                    reset("reset-provider", "grading", "provider", shown, cx)
                }),
                cx,
            ));
            // Rubric (assignments only).
            if matches!(self.level, Level::Assignment(..)) {
                let rubrics = c
                    .library
                    .library_names(LibraryKind::Rubric)
                    .unwrap_or_default();
                let mut rubric = Select::new(
                    "set-rubric",
                    rubrics.iter().map(|n| Choice::new(n.clone(), n.clone())),
                )
                .label("Rubric")
                .placeholder("Choose a rubric…")
                .disabled(rubrics.is_empty())
                .on_change(cx.listener(|form, v: &SharedString, _, cx| {
                    form.write("grading", "rubric", Some(v.as_ref().into()), cx);
                }));
                if let Some(current) = &e.grading.rubric {
                    rubric = rubric.selected(current.clone());
                }
                column = column.child(row(
                    "Rubric",
                    "What each submission is graded against.",
                    rubric.into_any_element(),
                    None,
                    cx,
                ));
            }
            // Prompts.
            let prompts = c
                .library
                .library_names(LibraryKind::Prompt)
                .unwrap_or_default();
            let chosen: Vec<SharedString> = e
                .grading
                .prompts
                .iter()
                .map(|s| SharedString::from(s.clone()))
                .collect();
            let instructions = MultiSelect::new(
                "set-prompts",
                prompts.iter().map(|n| Choice::new(n.clone(), n.clone())),
            )
            .label("Grading instructions")
            .selected(chosen)
            .on_change(cx.listener(|form, values: &[SharedString], _, cx| {
                let mut array = Array::new();
                for v in values {
                    array.push(v.as_ref());
                }
                form.write("grading", "prompts", Some(array.into()), cx);
            }));
            column = column.child(row(
                "Grading instructions",
                "Prompts from the Library, sent to the model in this order.",
                instructions.into_any_element(),
                here("grading", "prompts").then(|| {
                    reset(
                        "reset-prompts",
                        "grading",
                        "prompts",
                        p.grading.prompts.join(", "),
                        cx,
                    )
                }),
                cx,
            ));
            // Parallel requests.
            let parallel = Stepper::new("set-parallel", f64::from(e.grading.max_parallel))
                .range(1.0, 32.0)
                .step(1.0)
                .on_change(by_value(
                    cx,
                    move |form: &mut Self, v: f64, cx: &mut Context<Self>| {
                        #[allow(clippy::cast_possible_truncation)]
                        let n = v.round() as i64;
                        form.write("grading", "max_parallel", Some(n.into()), cx);
                    },
                ));
            column = column.child(row(
                "Students graded at once",
                "Lower this for a local model on one GPU (2 is safe); raise it for cloud models.",
                parallel.into_any_element(),
                here("grading", "max_parallel").then(|| {
                    reset(
                        "reset-parallel",
                        "grading",
                        "max_parallel",
                        p.grading.max_parallel.to_string(),
                        cx,
                    )
                }),
                cx,
            ));
            if self.shows_files(cx) {
                // Page images.
                let visual = Switch::new("set-visual", e.processing.visual_evaluation)
                    .label("Send page images")
                    .on_change(by_value(
                        cx,
                        move |form: &mut Self, on: bool, cx: &mut Context<Self>| {
                            form.write("processing", "visual_evaluation", Some(on.into()), cx);
                        },
                    ));
                column = column.child(row(
                    "Page images",
                    "Also send images of PDF and slide pages, for models that can see.",
                    visual.into_any_element(),
                    here("processing", "visual_evaluation").then(|| {
                        let shown = if p.processing.visual_evaluation {
                            "on"
                        } else {
                            "off"
                        };
                        reset(
                            "reset-visual",
                            "processing",
                            "visual_evaluation",
                            shown.to_owned(),
                            cx,
                        )
                    }),
                    cx,
                ));
                // Clean HTML.
                let clean = Switch::new("set-clean", e.processing.clean_html)
                    .label("Clean up web pages")
                    .on_change(by_value(
                        cx,
                        move |form: &mut Self, on: bool, cx: &mut Context<Self>| {
                            form.write("processing", "clean_html", Some(on.into()), cx);
                        },
                    ));
                column = column.child(row(
                    "Clean up web pages",
                    "Drop scripts, styles, and page furniture from HTML submissions.",
                    clean.into_any_element(),
                    here("processing", "clean_html").then(|| {
                        let shown = if p.processing.clean_html { "on" } else { "off" };
                        reset(
                            "reset-clean",
                            "processing",
                            "clean_html",
                            shown.to_owned(),
                            cx,
                        )
                    }),
                    cx,
                ));
            }
            // Reports.
            let detail = Select::new(
                "set-detail",
                [
                    Choice::new("full", "Every criterion"),
                    Choice::new("slim", "Only lost points"),
                ],
            )
            .label("Feedback detail")
            .selected(match e.scoring.report_detail {
                tata_core::score::ReportDetail::Full => "full",
                tata_core::score::ReportDetail::Slim => "slim",
            })
            .on_change(cx.listener(|form, v: &SharedString, _, cx| {
                form.write("scoring", "report_detail", Some(v.as_ref().into()), cx);
            }));
            column = column.child(row(
                "Feedback detail",
                "What the feedback sent to students lists.",
                detail.into_any_element(),
                here("scoring", "report_detail").then(|| {
                    reset(
                        "reset-detail",
                        "scoring",
                        "report_detail",
                        "default".to_owned(),
                        cx,
                    )
                }),
                cx,
            ));
            let labels = Select::new(
                "set-labels",
                [
                    Choice::new("auto", "Automatic").note("Coding labels with the lab prompt"),
                    Choice::new("coding", "Correct / Partial / Incorrect"),
                    Choice::new("general", "Perfect / Flawed / Invalid"),
                ],
            )
            .label("Rating labels on Canvas")
            .selected(e.publish.labels.as_str())
            .on_change(cx.listener(|form, v: &SharedString, _, cx| {
                form.write("publish", "labels", Some(v.as_ref().into()), cx);
            }));
            column = column.child(row(
                "Rating labels on Canvas",
                "The words students see for each level of a criterion when grades are published.",
                labels.into_any_element(),
                here("publish", "labels").then(|| {
                    reset(
                        "reset-labels",
                        "publish",
                        "labels",
                        p.publish.labels.as_str().to_owned(),
                        cx,
                    )
                }),
                cx,
            ));
            let share = Switch::new("set-share-descriptions", e.publish.sync_descriptions)
                .label("Show descriptions to students on Canvas")
                .on_change(by_value(
                    cx,
                    move |form: &mut Self, on: bool, cx: &mut Context<Self>| {
                        form.write("publish", "sync_descriptions", Some(on.into()), cx);
                    },
                ));
            column = column.child(row(
                "Descriptions on Canvas",
                "Off: what earns credit and each level's guidance stay in TATA, because they often \
                 give the answer away. On: they are sent with the rubric, where every student can \
                 read them.",
                share.into_any_element(),
                here("publish", "sync_descriptions").then(|| {
                    let shown = if p.publish.sync_descriptions {
                        "on"
                    } else {
                        "off"
                    };
                    reset(
                        "reset-share-descriptions",
                        "publish",
                        "sync_descriptions",
                        shown.to_owned(),
                        cx,
                    )
                }),
                cx,
            ));
            let style = Select::new(
                "set-style",
                [
                    Choice::new("markdown", "Markdown"),
                    Choice::new("plain", "Plain text"),
                    Choice::new("html", "HTML"),
                ],
            )
            .label("Feedback format")
            .selected(match e.scoring.output_style {
                tata_core::score::ReportStyle::Markdown => "markdown",
                tata_core::score::ReportStyle::Plain => "plain",
                tata_core::score::ReportStyle::Html => "html",
            })
            .on_change(cx.listener(|form, v: &SharedString, _, cx| {
                form.write("scoring", "output_style", Some(v.as_ref().into()), cx);
            }));
            column = column.child(row(
                "Feedback format",
                "How the feedback is written, for where it is pasted.",
                style.into_any_element(),
                here("scoring", "output_style").then(|| {
                    reset(
                        "reset-style",
                        "scoring",
                        "output_style",
                        "default".to_owned(),
                        cx,
                    )
                }),
                cx,
            ));
        }

        if matches!(self.part, Part::Grading | Part::Both) && self.shows_discussions(cx) {
            column = column.child(section("Discussions", cx));
            #[allow(clippy::type_complexity)]
            let rows: [(
                &'static str,
                &'static str,
                &'static str,
                &'static str,
                u32,
                u32,
            ); 3] = [
                (
                    "set-required-posts",
                    "required_posts",
                    "Posts asked for",
                    "Posts that start a thread each student should write. 0 asks for none.",
                    e.discussion.required_posts,
                    p.discussion.required_posts,
                ),
                (
                    "set-required-replies",
                    "required_replies",
                    "Replies asked for",
                    "Replies to classmates each student should write. 0 asks for none.",
                    e.discussion.required_replies,
                    p.discussion.required_replies,
                ),
                (
                    "set-min-words",
                    "min_words",
                    "Words to count",
                    "A post or reply shorter than this does not count toward what is asked for. \
                     0 counts every entry.",
                    e.discussion.min_words,
                    p.discussion.min_words,
                ),
            ];
            for (id, key, title, help, value, parent) in rows {
                let stepper = Stepper::new(id, f64::from(value))
                    .range(0.0, if key == "min_words" { 500.0 } else { 20.0 })
                    .step(if key == "min_words" { 10.0 } else { 1.0 })
                    .on_change(by_value(
                        cx,
                        move |form: &mut Self, v: f64, cx: &mut Context<Self>| {
                            #[allow(clippy::cast_possible_truncation)]
                            let n = v.round().max(0.0) as i64;
                            form.write("discussion", key, Some(n.into()), cx);
                        },
                    ));
                column = column.child(row(
                    title,
                    help,
                    stepper.into_any_element(),
                    here("discussion", key).then(|| {
                        let reset_id = match key {
                            "required_posts" => "reset-required-posts",
                            "required_replies" => "reset-required-replies",
                            _ => "reset-min-words",
                        };
                        reset(reset_id, "discussion", key, parent.to_string(), cx)
                    }),
                    cx,
                ));
            }
        }

        if matches!(self.part, Part::Similarity | Part::Both) {
            column = column.child(section("Similarity", cx));
            #[allow(clippy::cast_possible_truncation)]
            let percent = (e.plagiarism.display_threshold * 100.0).round();
            let threshold = div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div().flex_1().child(
                        Slider::new("set-threshold", percent)
                            .label("Flag pairs at")
                            .range(50.0, 100.0)
                            .step(5.0)
                            .on_change(by_value(
                                cx,
                                move |form: &mut Self, v: f64, cx: &mut Context<Self>| {
                                    form.write(
                                        "plagiarism",
                                        "display_threshold",
                                        Some((v / 100.0).into()),
                                        cx,
                                    );
                                },
                            )),
                    ),
                )
                .child(Caption::new(format!("{percent:.0} %")));
            column = column.child(row(
                "Flag pairs at",
                "Pairs that share at least this much are listed as flagged.",
                threshold.into_any_element(),
                here("plagiarism", "display_threshold").then(|| {
                    reset(
                        "reset-threshold",
                        "plagiarism",
                        "display_threshold",
                        format!("{:.0} %", p.plagiarism.display_threshold * 100.0),
                        cx,
                    )
                }),
                cx,
            ));
            if self.shows_files(cx) {
                let extensions = self.extensions.get_or_insert_with(|| {
                    let text = e.plagiarism.code_extensions.join(", ");
                    let input = cx.new(|cx| {
                        let mut input =
                            TextInput::new(window, cx).placeholder(".py, .ipynb, .java");
                        input.set_text(text, cx);
                        input
                    });
                    cx.subscribe(&input, |form: &mut Self, input, event: &InputEvent, cx| {
                        if matches!(event, InputEvent::Submit | InputEvent::Blur) {
                            let mut array = Array::new();
                            for ext in input
                                .read(cx)
                                .text()
                                .split([',', ' '])
                                .filter(|x| !x.trim().is_empty())
                            {
                                let ext = ext.trim();
                                let ext = if ext.starts_with('.') {
                                    ext.to_owned()
                                } else {
                                    format!(".{ext}")
                                };
                                array.push(ext);
                            }
                            form.write("plagiarism", "code_extensions", Some(array.into()), cx);
                        }
                    })
                    .detach();
                    input
                });
                column = column.child(row(
                    "Code file types",
                    "Files compared as code (the rest as prose), separated by commas.",
                    Input::new(extensions).into_any_element(),
                    here("plagiarism", "code_extensions").then(|| {
                        reset(
                            "reset-extensions",
                            "plagiarism",
                            "code_extensions",
                            p.plagiarism.code_extensions.join(", "),
                            cx,
                        )
                    }),
                    cx,
                ));
            }
        }

        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .when(self.level != Level::Workspace, |d| {
                d.child(Caption::new(
                    "Values here override the defaults; anything not changed here follows them.",
                ))
            })
            .child(column)
            .map(|d| match self.level {
                Level::Workspace => d,
                Level::Course(c) => d.child(remove_row(&self.state, RenameTarget::Course(c), cx)),
                Level::Assignment(c, a) => {
                    d.child(remove_row(&self.state, RenameTarget::Assignment(c, a), cx))
                }
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .p_2()
                        .rounded(theme.radius(Radius::Md))
                        .bg(theme.colors.danger_subtle)
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(e),
                )
            })
            .into_any_element()
    }
}
