//! Setup: connect Canvas, choose the grading model, import assignments.
//!
//! Shown on first run and reachable from the sidebar later. Every step
//! checks itself (a live Canvas test, Ollama auto-detection) so the TA never
//! edits a config file.

use std::collections::BTreeSet;

use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    forms::{Choice, Input, Select, TextInput},
    primitives::IconName,
    theme::{ActiveTheme, ControlSize, Radius, TextSize},
    typography::Caption,
};
use gpui_kit::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};
use tata_canvas::{CanvasClient, models};
use tata_core::{edit::TomlFile, workspace::LibraryKind};
use tata_pipeline::{SecretSource, Secrets};
use tata_secrets::KeyringSecrets;

use crate::{
    state::{AppState, run_io},
    views::{shell::short_course_name, widgets::Page},
};

enum Canvas {
    Unknown,
    Testing,
    Connected(String),
    Failed(String),
}

enum Ollama {
    Probing,
    Absent,
    Found(Vec<String>),
}

pub struct SetupView {
    state: Entity<AppState>,
    url: Entity<TextInput>,
    token: Entity<TextInput>,
    canvas: Canvas,
    courses: Option<Vec<models::Course>>,
    open_course: Option<u64>,
    assignments: Option<Result<Vec<models::Assignment>, String>>,
    /// The open course's discussion topics no assignment grades.
    topics: Vec<models::DiscussionTopic>,
    ollama: Ollama,
    /// API key field for the chosen cloud provider.
    provider_key: Entity<TextInput>,
    key_saved: Option<Result<(), String>>,
    /// Shown inside Settings: one card, without the page around it.
    pub only: Option<SetupCard>,
    /// Moving a TATA v1 data folder in.
    migration: Option<Migration>,
}

/// A v1 folder on its way into the workspace.
struct Migration {
    folder: std::path::PathBuf,
    phase: MigrationPhase,
}

enum MigrationPhase {
    Previewing,
    Preview(tata_migrate::Report),
    Moving,
    Done(tata_migrate::Report),
    Failed(String),
}

/// One card of Setup, for embedding in Settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetupCard {
    Canvas,
}

impl SetupView {
    pub fn new(state: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        let saved_url = state
            .read(cx)
            .pipeline
            .as_ref()
            .and_then(|p| p.workspace.canvas().ok())
            .and_then(|c| c.base_url)
            .unwrap_or_default();
        let has_token = KeyringSecrets.canvas_token().is_some();
        let token_locked =
            !has_token && KeyringSecrets.canvas_token_source() == Some(SecretSource::LockedKeyring);
        let url = cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .label("Canvas address")
                .placeholder("https://your-school.instructure.com");
            input.set_text(saved_url.clone(), cx);
            input
        });
        let token = cx.new(|cx| {
            TextInput::new(window, cx)
                .label("Access token")
                .placeholder(if has_token {
                    "Saved — paste a new one to replace it"
                } else if token_locked {
                    "Saved, but the system keyring is locked — unlock it, then reopen TATA"
                } else {
                    "Canvas → Account → Settings → New Access Token"
                })
                .masked()
        });
        let provider_key = cx.new(|cx| {
            TextInput::new(window, cx)
                .label("API key")
                .placeholder("Stored in the system keyring")
                .masked()
        });
        let mut view = Self {
            state,
            url,
            token,
            canvas: Canvas::Unknown,
            courses: None,
            open_course: None,
            assignments: None,
            topics: Vec::new(),
            ollama: Ollama::Probing,
            provider_key,
            key_saved: None,
            only: None,
            migration: None,
        };
        run_io(
            cx,
            tata_llm::local::ollama_models(tata_llm::local::OLLAMA),
            |view: &mut Self, models, cx| {
                view.ollama = models.map_or(Ollama::Absent, Ollama::Found);
                cx.notify();
            },
        );
        if !saved_url.is_empty() && has_token {
            view.connect(cx);
        }
        view
    }

    fn client(&self, cx: &App) -> Result<CanvasClient, String> {
        let url = self.url.read(cx).text().trim().to_owned();
        let token = KeyringSecrets.canvas_token().ok_or_else(|| {
            if KeyringSecrets.canvas_token_source() == Some(SecretSource::LockedKeyring) {
                "Your saved token cannot be read: the system keyring is locked. Unlock it, then \
                 try again."
                    .to_owned()
            } else {
                "Paste your access token.".to_owned()
            }
        })?;
        CanvasClient::new(&url, &token).map_err(|e| e.to_string())
    }

    /// Saves what was typed, then tests the connection and lists courses.
    fn save_and_connect(&mut self, cx: &mut Context<Self>) {
        let url = self.url.read(cx).text().trim().to_owned();
        let token = self.token.read(cx).text().trim().to_owned();
        if let Some(pipeline) = &self.state.read(cx).pipeline {
            let saved =
                TomlFile::open(pipeline.workspace.root().join("tata.toml")).and_then(|mut f| {
                    f.set("canvas", "base_url", url.as_str())?;
                    f.save()
                });
            if let Err(e) = saved {
                self.canvas = Canvas::Failed(e.to_string());
                cx.notify();
                return;
            }
        }
        if !token.is_empty() {
            if let Err(e) = KeyringSecrets::set_canvas_token(&token) {
                self.canvas =
                    Canvas::Failed(format!("Could not save the token in the keyring: {e}"));
                cx.notify();
                return;
            }
            self.token.update(cx, |t, cx| t.set_text("", cx));
        }
        self.connect(cx);
    }

    /// Asks for a v1 `data` folder and previews moving it in.
    fn pick_v1(&mut self, cx: &mut Context<Self>) {
        self.migration = None;
        cx.notify();
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Preview moving in".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| view.migrate(folder, true, cx));
            }
        })
        .detach();
    }

    /// Runs the migration (a dry run first, then for real).
    fn migrate(&mut self, folder: std::path::PathBuf, dry_run: bool, cx: &mut Context<Self>) {
        let Some(root) = self
            .state
            .read(cx)
            .pipeline
            .as_ref()
            .map(|p| p.workspace.root().to_owned())
        else {
            return;
        };
        self.migration = Some(Migration {
            folder: folder.clone(),
            phase: if dry_run {
                MigrationPhase::Previewing
            } else {
                MigrationPhase::Moving
            },
        });
        cx.notify();
        let source = folder.clone();
        run_io(
            cx,
            async move {
                tata_migrate::migrate(&source, &root, dry_run, &|_| {})
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                let phase = match result {
                    Ok(report) if report.dry_run => MigrationPhase::Preview(report),
                    Ok(report) => {
                        view.state.update(cx, AppState::reload);
                        MigrationPhase::Done(report)
                    }
                    Err(e) => MigrationPhase::Failed(e),
                };
                view.migration = Some(Migration { folder, phase });
                cx.notify();
            },
        );
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let client = match self.client(cx) {
            Ok(client) => client,
            Err(e) => {
                self.canvas = Canvas::Failed(e);
                cx.notify();
                return;
            }
        };
        self.canvas = Canvas::Testing;
        cx.notify();
        run_io(
            cx,
            async move {
                let me = client.profile().await?;
                let courses = client.courses().await?;
                Ok::<_, tata_canvas::CanvasError>((me.name, courses))
            },
            |view: &mut Self, result, cx| {
                match result {
                    Ok((name, courses)) => {
                        view.canvas = Canvas::Connected(name);
                        view.courses = Some(
                            courses
                                .into_iter()
                                .filter(models::Course::is_teaching)
                                .collect(),
                        );
                    }
                    Err(e) => view.canvas = Canvas::Failed(e.to_string()),
                }
                cx.notify();
            },
        );
    }

    fn open_course(&mut self, course_id: u64, cx: &mut Context<Self>) {
        self.open_course = Some(course_id);
        self.assignments = None;
        self.topics.clear();
        cx.notify();
        let Ok(client) = self.client(cx) else { return };
        let topics = client.clone();
        run_io(
            cx,
            async move { topics.discussion_topics(course_id).await },
            move |view: &mut Self, result, cx| {
                // Listing topics is extra: a failure leaves the list empty.
                if view.open_course == Some(course_id)
                    && let Ok(all) = result
                {
                    view.topics = all.into_iter().filter(|t| !t.is_graded()).collect();
                    cx.notify();
                }
            },
        );
        run_io(
            cx,
            async move {
                client
                    .assignments(course_id)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |view: &mut Self, result, cx| {
                if view.open_course == Some(course_id) {
                    view.assignments = Some(result);
                    cx.notify();
                }
            },
        );
    }

    fn set_default_provider(&self, name: &str, cx: &mut Context<Self>) {
        let Some(pipeline) = self.state.read(cx).pipeline.clone() else {
            return;
        };
        let saved =
            TomlFile::open(pipeline.workspace.root().join("tata.toml")).and_then(|mut f| {
                f.set("grading", "provider", name)?;
                f.save()
            });
        self.written(saved.map_err(|e| e.to_string()), cx);
    }

    /// After a settings file was written: everything reads it again, or the
    /// TA hears why it could not be.
    fn written(&self, saved: Result<(), String>, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            match saved {
                Ok(()) => s.revision += 1,
                Err(e) => s.fail(&e, cx),
            }
            cx.notify();
        });
        cx.notify();
    }

    fn set_ollama_model(&self, model: &str, cx: &mut Context<Self>) {
        let Some(pipeline) = self.state.read(cx).pipeline.clone() else {
            return;
        };
        let path = pipeline
            .workspace
            .library_path(LibraryKind::Provider, "ollama");
        let saved = TomlFile::open(path).and_then(|mut f| {
            // Provider files are flat: keys live at the top level.
            f.set_top("model", model);
            f.save()
        });
        self.written(saved.map_err(|e| e.to_string()), cx);
    }
}

/// What a migration report says, in a few lines.
fn migration_lines(r: &tata_migrate::Report) -> Vec<String> {
    use tata_migrate::{AssignmentOutcome, LibraryOutcome};
    let (mut moved, mut grades, mut again) = (0, 0, 0);
    let mut lines = Vec::new();
    for course in &r.courses {
        for a in &course.assignments {
            match &a.outcome {
                AssignmentOutcome::Migrated {
                    grades: kept,
                    regrade,
                    ..
                } => {
                    moved += 1;
                    grades += kept;
                    again += regrade.len();
                }
                AssignmentOutcome::Skipped { reason } => {
                    lines.push(format!("{} is left out: {reason}", a.name));
                }
            }
        }
    }
    let library: Vec<String> = r
        .library
        .iter()
        .filter(|i| i.outcome != LibraryOutcome::AlreadyThere)
        .map(|i| format!("{} {}", i.kind, i.name))
        .collect();
    let mut out = vec![format!(
        "{moved} assignment(s) and {grades} grade(s){}",
        if again > 0 {
            format!("; {again} student(s) will be graded again")
        } else {
            String::new()
        }
    )];
    if !library.is_empty() {
        out.push(format!("Library: {}", library.join(", ")));
    }
    out.extend(lines);
    out.extend(r.notes.iter().cloned());
    out
}

/// Moving a TATA v1 data folder in: pick, preview, then move.
fn migration_card(migration: Option<&Migration>, cx: &Context<SetupView>) -> impl IntoElement {
    let theme = cx.theme();
    let pick = Button::new("v1-pick", "Choose a v1 data folder…")
        .icon(IconName::FolderOpen)
        .variant(ButtonVariant::Secondary)
        .on_click(cx.listener(|view, _, _, cx| view.pick_v1(cx)));
    let mut card = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_5()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface)
        .child(
            div()
                .text_size(theme.text_size(TextSize::Lg))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Coming from TATA v1?"),
        )
        .child(Caption::new(
            "Move a v1 data folder in: its rubrics, prompts, courses, and grades. The v1 folder \
             is not changed.",
        ));
    let Some(m) = migration else {
        return card.child(div().flex().child(pick));
    };
    let folder = m.folder.display().to_string();
    let list = |lines: Vec<String>| {
        let mut list = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(theme.text_size(TextSize::Sm));
        for line in lines {
            list = list.child(line);
        }
        list
    };
    card = match &m.phase {
        MigrationPhase::Previewing => card.child(Caption::new(format!("Reading {folder}…"))),
        MigrationPhase::Moving => card.child(Caption::new(format!("Moving {folder} in…"))),
        MigrationPhase::Failed(e) => card
            .child(div().text_color(theme.colors.danger).child(e.clone()))
            .child(div().flex().child(pick)),
        MigrationPhase::Preview(report) => {
            let source = m.folder.clone();
            card.child(Caption::new(format!(
                "From {folder}; nothing is written yet:"
            )))
            .child(list(migration_lines(report)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("v1-move", "Move in")
                            .icon(IconName::FolderPlus)
                            .variant(ButtonVariant::Primary)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.migrate(source.clone(), false, cx);
                            })),
                    )
                    .child(
                        Button::new("v1-cancel", "Cancel")
                            .icon(IconName::X)
                            .variant(ButtonVariant::Ghost)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.migration = None;
                                cx.notify();
                            })),
                    ),
            )
        }
        MigrationPhase::Done(report) => card
            .child(Badge::new("Moved in").tone(Tone::Success))
            .child(list(migration_lines(report))),
    };
    card
}

fn card(title: &'static str, done: bool, cx: &App) -> gpui_kit::Div {
    let theme = cx.theme();
    div()
        .flex()
        .flex_col()
        .gap_4()
        .p_5()
        .rounded(theme.radius(Radius::Lg))
        .border_1()
        .border_color(theme.colors.border)
        .bg(theme.colors.surface)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Lg))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .when(done, |d| d.child(Badge::new("ready").tone(Tone::Success))),
        )
}

impl Render for SetupView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.state.read(cx);
        let Some(pipeline) = &state.pipeline else {
            return div().into_any_element();
        };
        let ws = &pipeline.workspace;
        let imported: BTreeSet<u64> = state
            .courses
            .iter()
            .flat_map(|c| c.assignments.iter().map(|a| a.id))
            .collect();
        let has_courses = !state.courses.is_empty();

        // ----- Canvas -----
        let connected = matches!(self.canvas, Canvas::Connected(_));
        let status = match &self.canvas {
            Canvas::Unknown => {
                Caption::new("Your token is stored in the system keyring, never in a file.")
                    .into_any_element()
            }
            Canvas::Testing => Badge::new("Connecting…")
                .tone(Tone::Info)
                .into_any_element(),
            Canvas::Connected(name) => Badge::new(format!("Connected as {name}"))
                .tone(Tone::Success)
                .into_any_element(),
            Canvas::Failed(e) => div()
                .text_size(theme.text_size(TextSize::Sm))
                .text_color(theme.colors.danger)
                .child(e.clone())
                .into_any_element(),
        };
        // In Settings the card stands alone, so it has no number.
        let title = match self.only {
            Some(SetupCard::Canvas) => "Connect Canvas",
            None => "1 · Connect Canvas",
        };
        let canvas = card(title, connected, cx)
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().child(Input::new(&self.url)))
                    .child(div().flex_1().child(Input::new(&self.token))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("canvas-save", "Save & test")
                            .icon(IconName::Link)
                            .variant(ButtonVariant::Primary)
                            .loading(matches!(self.canvas, Canvas::Testing))
                            .on_click(cx.listener(|view, _, _, cx| view.save_and_connect(cx))),
                    )
                    .child(status),
            );

        // ----- Model -----
        let providers = ws.library_names(LibraryKind::Provider).unwrap_or_default();
        let default_provider = TomlFile::open(ws.root().join("tata.toml"))
            .ok()
            .and_then(|f| {
                f.get("grading", "provider")
                    .and_then(|v| v.as_str().map(str::to_owned))
            });
        let ollama_model = ws.provider("ollama").ok().map(|p| p.model);
        let mut provider_select = Select::new(
            "default-provider",
            providers.iter().map(|n| Choice::new(n.clone(), n.clone())),
        )
        .label("Grading model")
        .placeholder("Choose a model…")
        .disabled(providers.is_empty())
        .on_change(cx.listener(|view, value: &SharedString, _, cx| {
            view.set_default_provider(value, cx);
        }));
        if let Some(current) = &default_provider {
            provider_select = provider_select.selected(current.clone());
        }
        let provider_row = div().max_w(px(360.)).child(provider_select);
        let ollama_note = match &self.ollama {
            Ollama::Probing => Caption::new("Looking for Ollama on this computer…").into_any_element(),
            Ollama::Absent => Caption::new(
                "Ollama is not running. Install it from ollama.com and run `ollama serve`, or pick a cloud provider.",
            )
            .into_any_element(),
            Ollama::Found(models) => {
                let mut select = Select::new(
                    "ollama-model",
                    models.iter().map(|m| Choice::new(m.clone(), m.clone())),
                )
                .label("Ollama model")
                .placeholder("Choose an Ollama model…")
                .on_change(cx.listener(|view, value: &SharedString, _, cx| {
                    view.set_ollama_model(value, cx);
                }));
                if let Some(current) = ollama_model.as_deref().filter(|m| models.iter().any(|x| x == m)) {
                    select = select.selected(current.to_owned());
                }
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(Caption::new("Ollama model"))
                    .child(div().flex_1().max_w(px(360.)).child(select))
                    .into_any_element()
            }
        };
        let cloud = default_provider
            .as_deref()
            .and_then(|name| ws.provider(name).ok())
            .filter(|p| !p.is_local());
        let model = card("2 · Choose a grading model", default_provider.is_some(), cx)
            .child(Caption::new(
                "Used for every assignment unless an assignment picks another.",
            ))
            .child(provider_row)
            .child(ollama_note)
            .when_some(cloud, |card, provider| {
                let has_key = KeyringSecrets.provider_key(&provider).is_some();
                let saved = match &self.key_saved {
                    Some(Ok(())) => Badge::new("Key saved")
                        .tone(Tone::Success)
                        .into_any_element(),
                    Some(Err(e)) => Caption::new(e.clone()).into_any_element(),
                    None if has_key => Badge::new("Key on file")
                        .tone(Tone::Success)
                        .into_any_element(),
                    None => Caption::new(format!("{} needs an API key.", provider.name))
                        .into_any_element(),
                };
                card.child(
                    div()
                        .flex()
                        .items_end()
                        .gap_3()
                        .child(div().w(px(360.)).child(Input::new(&self.provider_key)))
                        .child(
                            Button::new("save-key", "Save key")
                                .icon(IconName::Key)
                                .variant(ButtonVariant::Secondary)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let key = view.provider_key.read(cx).text().to_owned();
                                    view.key_saved = Some(
                                        KeyringSecrets::set_provider_key(&provider, &key)
                                            .map_err(|e| e.to_string()),
                                    );
                                    view.provider_key.update(cx, |t, cx| t.set_text("", cx));
                                    cx.notify();
                                })),
                        )
                        .child(saved),
                )
            });

        // ----- Import -----
        let mut import = card("3 · Import assignments", has_courses, cx);
        match &self.courses {
            None => import = import.child(Caption::new("Connect Canvas to see your courses.")),
            Some(courses) if courses.is_empty() => {
                import = import.child(Caption::new("No courses where you are a TA or teacher."));
            }
            Some(courses) => {
                let mut list = div().flex().flex_wrap().gap_2();
                for course in courses {
                    let id = course.id;
                    let open = self.open_course == Some(id);
                    list = list.child(
                        Button::new(
                            SharedString::from(format!("course-{id}")),
                            short_course_name(&course.name),
                        )
                        .icon(IconName::BookOpen)
                        .size(ControlSize::Sm)
                        .variant(if open {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        })
                        .on_click(cx.listener(move |view, _, _, cx| view.open_course(id, cx))),
                    );
                }
                import = import.child(list);
                let course = self
                    .open_course
                    .and_then(|id| courses.iter().find(|c| c.id == id));
                if let Some(course) = course {
                    import = import.child(match &self.assignments {
                        None => Caption::new("Loading assignments…").into_any_element(),
                        Some(Err(e)) => Caption::new(e.clone()).into_any_element(),
                        Some(Ok(list)) if list.is_empty() => {
                            Caption::new("This course has no assignments yet.").into_any_element()
                        }
                        Some(Ok(list)) => {
                            let left: Vec<_> = list
                                .iter()
                                .filter(|a| !imported.contains(&a.id))
                                .map(|a| tata_service::AssignmentKey {
                                    course_id: course.id,
                                    assignment_id: a.id,
                                })
                                .collect();
                            let importing = left
                                .iter()
                                .any(|k| self.state.read(cx).importing.contains(&k.assignment_id));
                            let import_all = (left.len() > 1).then(|| {
                                let state = self.state.clone();
                                let label = if importing {
                                    format!("Importing, {} left…", left.len())
                                } else {
                                    format!("Import all {}", left.len())
                                };
                                div().flex().child(
                                    Button::new("import-all", label)
                                        .size(ControlSize::Sm)
                                        .icon(IconName::Download)
                                        .variant(ButtonVariant::Secondary)
                                        .disabled(importing)
                                        .on_click(move |_, _, cx| {
                                            let keys = left.clone();
                                            state.update(cx, |s, cx| s.import(keys, cx));
                                        }),
                                )
                            });
                            let mut rows = div()
                                .id("import-list")
                                .flex()
                                .flex_col()
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .rounded(theme.radius(Radius::Md))
                                .border_1()
                                .border_color(theme.colors.border);
                            for a in list {
                                let done = imported.contains(&a.id);
                                let busy = self.state.read(cx).importing.contains(&a.id);
                                let state = self.state.clone();
                                let (course_id, aid) = (course.id, a.id);
                                rows = rows.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_3()
                                        .px_3()
                                        .py_2()
                                        .border_b_1()
                                        .border_color(theme.colors.border)
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(theme.text_size(TextSize::Sm))
                                                        .child(a.name.clone()),
                                                )
                                                .child(Caption::new(import_caption(a))),
                                        )
                                        .child(
                                            Button::new(
                                                SharedString::from(format!("import-{aid}")),
                                                if done {
                                                    "Imported"
                                                } else if busy {
                                                    "Importing…"
                                                } else {
                                                    "Import"
                                                },
                                            )
                                            .size(ControlSize::Sm)
                                            .icon(if done {
                                                IconName::Check
                                            } else {
                                                IconName::Plus
                                            })
                                            .variant(if done {
                                                ButtonVariant::Ghost
                                            } else {
                                                ButtonVariant::Secondary
                                            })
                                            .disabled(done || busy)
                                            .on_click(
                                                move |_, _, cx| {
                                                    state.update(cx, |s, cx| {
                                                        s.import(
                                                            vec![tata_service::AssignmentKey {
                                                                course_id,
                                                                assignment_id: aid,
                                                            }],
                                                            cx,
                                                        );
                                                    });
                                                },
                                            ),
                                        ),
                                );
                            }
                            div()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .children(import_all)
                                .child(rows)
                                .children(ungraded_topics(self, course.id, cx))
                                .into_any_element()
                        }
                    });
                }
            }
        }

        if let Some(only) = self.only {
            return match only {
                SetupCard::Canvas => canvas.into_any_element(),
            };
        }
        let close = {
            let state = self.state.clone();
            Button::new("setup-done", "Done")
                .icon(IconName::Check)
                .variant(ButtonVariant::Primary)
                .disabled(!has_courses)
                .on_click(move |_, _, cx| state.update(cx, |s, cx| s.open_setup(false, cx)))
        };
        div()
            .id("setup-scroll")
            .size_full()
            .overflow_y_scroll()
            .child(
                Page::new("Set up TATA")
                    .subtitle("Three steps, then you are ready to grade.")
                    .action(close)
                    .child(
                        div()
                            .max_w(px(900.))
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(canvas)
                            .child(model)
                            .child(import)
                            .child(migration_card(self.migration.as_ref(), cx)),
                    ),
            )
            .into_any_element()
    }
}

/// Topics no assignment grades, which can be imported to read participation
/// and draft feedback (never published).
fn ungraded_topics(view: &SetupView, course_id: u64, cx: &App) -> Option<impl IntoElement> {
    if view.topics.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let state = view.state.read(cx);
    let imported: BTreeSet<u64> = state
        .courses
        .iter()
        .filter(|n| n.course.id == course_id)
        .flat_map(|n| &n.assignments)
        .filter(|a| a.standalone)
        .map(|a| a.id)
        .collect();
    let mut rows = div()
        .flex()
        .flex_col()
        .rounded(theme.radius(Radius::Md))
        .border_1()
        .border_color(theme.colors.border);
    for topic in &view.topics {
        let done = imported.contains(&topic.id);
        let busy = state.importing.contains(&topic.id);
        let handle = view.state.clone();
        let topic_id = topic.id;
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.colors.border)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme.text_size(TextSize::Sm))
                        .child(topic.title.clone()),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("import-topic-{topic_id}")),
                        if done {
                            "Imported"
                        } else if busy {
                            "Importing…"
                        } else {
                            "Import"
                        },
                    )
                    .size(ControlSize::Sm)
                    .icon(if done {
                        IconName::Check
                    } else {
                        IconName::Plus
                    })
                    .variant(if done {
                        ButtonVariant::Ghost
                    } else {
                        ButtonVariant::Secondary
                    })
                    .disabled(done || busy)
                    .on_click(move |_, _, cx| {
                        handle.update(cx, |s, cx| s.import_topic(course_id, topic_id, cx));
                    }),
                ),
        );
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pt_2()
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Ungraded discussions"),
            )
            .child(Caption::new(
                "No assignment grades these. Import one to see who took part and draft \
                 feedback; nothing is published for it.",
            ))
            .child(rows),
    )
}

/// "Due 2026-11-01 · Discussion": when it is due, and what students hand in
/// when that is not files.
fn import_caption(a: &models::Assignment) -> String {
    let due = a.due_at.as_deref().map_or_else(
        || "No due date".to_owned(),
        |d| format!("Due {}", d.get(..10).unwrap_or(d)),
    );
    match a.kind() {
        models::AssignmentKind::Submission => due,
        models::AssignmentKind::Discussion { .. } => format!("{due} · Discussion"),
        models::AssignmentKind::Quiz { .. } | models::AssignmentKind::NewQuiz => {
            format!("{due} · Quiz")
        }
    }
}
