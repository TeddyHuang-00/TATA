//! Application state shared by every view.
//!
//! [`AppState`] owns the opened workspace and pipeline, the course tree for
//! the sidebar, the current selection, and one [`Job`] per assignment that is
//! running (or last ran). Pipeline work runs on the tokio runtime; its events
//! come back over a channel and are folded into the state on the UI thread.

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};

use ely_core::{
    feedback::{Toast, Toaster},
    primitives::Severity,
};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::{App, AppContext, Context, Entity, Global};
use serde::{Deserialize, Serialize};
use tata_core::workspace::{Assignment, Course, Workspace};
use tata_pipeline::{Event, ItemStatus, Pipeline, Stage, Summary};
use tata_secrets::KeyringSecrets;
use tata_service::{AssignmentKey, OverrideRequest, Service};
use tokio_util::sync::CancellationToken;

/// The tokio runtime that drives network and pipeline work.
pub struct Runtime(pub tokio::runtime::Runtime);

impl Global for Runtime {}

impl Runtime {
    pub fn handle(cx: &App) -> tokio::runtime::Handle {
        cx.global::<Self>().0.handle().clone()
    }
}

/// Small per-user preferences kept outside any workspace.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Preferences {
    pub workspace: Option<PathBuf>,
    #[serde(default)]
    pub appearance: Appearance,
    /// Zoom for the whole interface (1.0 = 100 %).
    #[serde(default = "default_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub density: Density,
    /// Courses folded in the sidebar.
    #[serde(default)]
    pub collapsed_courses: std::collections::BTreeSet<u64>,
    /// Width of the course sidebar, in pixels (dragged by its edge).
    #[serde(default)]
    pub sidebar_width: Option<f32>,
    /// Width of the grading panel beside a submission, in pixels.
    #[serde(default)]
    pub panel_width: Option<f32>,
    /// Height of the grading panel stacked under a submission, in pixels.
    #[serde(default)]
    pub panel_height: Option<f32>,
    /// Students-table columns the user hid; Student is always shown.
    #[serde(default)]
    pub hidden_student_columns: Vec<String>,
    /// Class results show how each criterion went.
    #[serde(default)]
    pub class_details: bool,
}

/// Limits for the draggable widths.
pub const SIDEBAR_WIDTH: (f32, f32, f32) = (180.0, 260.0, 520.0);
pub const PANEL_WIDTH: (f32, f32, f32) = (300.0, 440.0, 900.0);
pub const PANEL_HEIGHT: (f32, f32, f32) = (180.0, 320.0, 800.0);

const fn default_scale() -> f32 {
    1.0
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            workspace: None,
            appearance: Appearance::default(),
            ui_scale: default_scale(),
            density: Density::default(),
            collapsed_courses: std::collections::BTreeSet::new(),
            sidebar_width: None,
            panel_width: None,
            panel_height: None,
            hidden_student_columns: Vec::new(),
            class_details: false,
        }
    }
}

/// How much room controls take.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

impl Density {
    pub const fn ely(self) -> ely_core::theme::Density {
        match self {
            Self::Compact => ely_core::theme::Density::Compact,
            Self::Standard => ely_core::theme::Density::Standard,
            Self::Comfortable => ely_core::theme::Density::Comfortable,
        }
    }
}

/// Interface zoom levels offered in Settings.
pub const UI_SCALES: [f32; 6] = [0.85, 0.9, 1.0, 1.1, 1.25, 1.5];

/// Light, dark, or whatever the system uses.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

impl Preferences {
    fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("edu", "TATA", "TATA")
            .map(|d| d.config_dir().join("preferences.toml"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    /// Reads saved preferences. A zoom outside the offered range (earlier
    /// versions saved 0 before the user ever picked one) reads as 100 %.
    fn parse(text: &str) -> Option<Self> {
        let mut prefs: Self = toml::from_str(text).ok()?;
        let (min, max) = (UI_SCALES[0], UI_SCALES[UI_SCALES.len() - 1]);
        if !(min..=max).contains(&prefs.ui_scale) {
            prefs.ui_scale = default_scale();
        }
        Some(prefs)
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = toml::to_string(self) {
            let _ = std::fs::write(path, text);
        }
    }
}

/// A course and its imported assignments, for the sidebar.
#[derive(Clone, Debug)]
pub struct CourseNode {
    pub course: Course,
    pub assignments: Vec<Assignment>,
}

/// Live progress of one student in a running job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StudentProgress {
    pub stage: Stage,
    pub status: ItemStatus,
}

/// Pipeline work on one assignment.
#[derive(Debug)]
pub struct Job {
    pub cancel: CancellationToken,
    pub stage: Option<Stage>,
    pub done: usize,
    pub total: usize,
    pub students: BTreeMap<u64, StudentProgress>,
    pub summaries: Vec<(Stage, Summary)>,
    pub notices: Vec<String>,
    pub running: bool,
    pub error: Option<String>,
}

impl Job {
    fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            stage: None,
            done: 0,
            total: 0,
            students: BTreeMap::new(),
            summaries: Vec::new(),
            notices: Vec::new(),
            running: true,
            error: None,
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::StageStarted { stage, total } => {
                self.stage = Some(stage);
                self.done = 0;
                self.total = total;
            }
            Event::Item {
                stage,
                student_id,
                status,
            } => {
                self.done += 1;
                self.students
                    .insert(student_id, StudentProgress { stage, status });
            }
            Event::Notice { message, .. } => self.notices.push(message),
            Event::StageFinished { stage, summary } => self.summaries.push((stage, summary)),
        }
    }

    /// How many students failed, over every stage that finished.
    pub fn failed(&self) -> usize {
        self.summaries.iter().map(|(_, s)| s.failed).sum()
    }

    /// Stop was pressed; the students in progress are being finished.
    pub fn stopping(&self) -> bool {
        self.running && self.cancel.is_cancelled()
    }

    /// Fraction of the current stage done, 0–1.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            #[allow(clippy::cast_precision_loss)]
            let f = self.done as f32 / self.total as f32;
            f.min(1.0)
        }
    }
}

enum Update {
    Event(Event),
    Finished(Result<(), String>),
}

/// Sections of the assignment page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssignmentTab {
    Students,
    /// A quiz, one question across the class.
    Questions,
    Similarity,
    Publish,
    Settings,
}

/// Sections of the Settings page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsSection {
    Appearance,
    Canvas,
    Models,
    Grading,
    Similarity,
    About,
}

impl SettingsSection {
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Canvas,
        Self::Models,
        Self::Grading,
        Self::Similarity,
        Self::About,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Canvas => "Canvas",
            Self::Models => "Models",
            Self::Grading => "Grading defaults",
            Self::Similarity => "Similarity",
            Self::About => "About",
        }
    }
}

/// The app's model.
/// A newer release, and how far installing it has come.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UpdateState {
    /// Asked for in About; no answer yet.
    Checking,
    /// Asked for in About: this is the newest release.
    Current,
    /// `installable`: this copy came from the installer and can update
    /// itself; otherwise the user downloads the release.
    Available {
        latest: String,
        installable: bool,
    },
    Installing {
        latest: String,
    },
    /// Installed; the new version starts with the next launch.
    Installed {
        version: String,
    },
    Failed {
        message: String,
    },
}

pub struct AppState {
    /// The chosen theme (saved in preferences).
    pub appearance: Appearance,
    /// Interface zoom (saved in preferences).
    pub ui_scale: f32,
    pub density: Density,
    /// Settings, when open, at this section.
    pub settings: Option<SettingsSection>,
    /// Courses folded in the sidebar (saved in preferences).
    pub collapsed: std::collections::BTreeSet<u64>,
    /// Course sidebar width (saved in preferences).
    pub sidebar_width: f32,
    /// Grading panel width (saved in preferences).
    pub panel_width: f32,
    /// Grading panel height when stacked (saved in preferences).
    pub panel_height: f32,
    /// Bumped when Canvas's submissions change from inside the app.
    pub canvas_revision: u64,
    /// Assignments being imported right now.
    pub importing: std::collections::BTreeSet<u64>,
    /// (assignment, student) the Publish tab is narrowed to.
    pub publish_student: Option<(u64, u64)>,
    /// A newer release of TATA, when one was found at startup.
    pub update: Option<UpdateState>,
    pub pipeline: Option<Pipeline>,
    /// The shared operations layer (same calls as the CLI and MCP server).
    pub service: Option<Service>,
    pub courses: Vec<CourseNode>,
    /// `(course id, assignment id)` of the open assignment.
    pub selected: Option<(u64, u64)>,
    pub jobs: BTreeMap<u64, Job>,
    /// Student whose grade is open for review, if any.
    pub reviewing: Option<u64>,
    /// The students as listed when one was opened, for previous and next.
    pub review_order: Vec<u64>,
    /// Which part of the assignment page is showing.
    pub tab: AssignmentTab,
    /// Pair of students open side by side in the similarity tab.
    pub comparing: Option<(u64, u64)>,
    /// Course whose overview is open (when no assignment is selected).
    pub course_page: Option<u64>,
    /// The library (rubrics, prompts, providers) is open.
    pub library_open: bool,
    /// The page to go back to from Settings, the Library, or Setup.
    return_to: Option<Place>,
    /// A problem opening the workspace, shown instead of the content.
    pub error: Option<String>,
    /// The workspace folder, also when it could not be opened.
    root: PathBuf,
    /// Bumped whenever grades change outside a job (TA overrides).
    pub revision: u64,
    /// The setup screen (Canvas, model, import) is open.
    pub show_setup: bool,
    /// The rename dialog, when open.
    pub renaming: Option<RenameTarget>,
    /// Last seen store change counter, to notice CLI/MCP edits.
    data_version: i64,
    /// Short messages in the window's corner (failed actions, finished runs).
    pub toaster: Entity<Toaster>,
    /// An action waiting for the TA's yes (see [`Self::ask`]).
    pub confirming: Option<Confirm>,
    /// Assignments whose rubric a model is drafting.
    pub drafting: std::collections::BTreeSet<u64>,
    /// Assignments whose similarity is being checked.
    pub similarity_checking: std::collections::BTreeSet<u64>,
    /// Course-wide checks in progress.
    pub course_checks: BTreeMap<u64, CourseCheck>,
    /// Why an assignment could not be checked, from the last course check.
    pub check_failures: BTreeMap<u64, String>,
    /// Which part of a course's page is showing.
    pub course_tab: CourseTab,
}

/// Whether a folder is a workspace, or empty and so free to become one.
fn usable_workspace(root: &std::path::Path) -> bool {
    root.join("tata.toml").is_file()
        || std::fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_none())
}

/// A page about a course: what is open on it.
#[derive(Clone, Copy, Debug)]
struct Place {
    selected: Option<(u64, u64)>,
    reviewing: Option<u64>,
    comparing: Option<(u64, u64)>,
    course_page: Option<u64>,
}

/// Progress of a course-wide similarity check.
#[derive(Clone, Debug)]
pub struct CourseCheck {
    pub done: usize,
    pub total: usize,
    /// The assignment being checked.
    pub current: String,
}

/// Sections of a course's page.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CourseTab {
    #[default]
    Assignments,
    Integrity,
    Settings,
}

/// What the rename dialog renames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenameTarget {
    Course(u64),
    /// Course id, assignment id.
    Assignment(u64, u64),
}

impl AppState {
    /// Opens the workspace remembered in preferences (or `~/TATA`, created
    /// on first run).
    pub fn new(cx: &mut Context<Self>) -> Self {
        let prefs = Preferences::load();
        let mut state = Self {
            appearance: prefs.appearance,
            ui_scale: prefs.ui_scale,
            density: prefs.density,
            settings: None,
            collapsed: prefs.collapsed_courses,
            sidebar_width: prefs.sidebar_width.unwrap_or(SIDEBAR_WIDTH.1),
            panel_width: prefs.panel_width.unwrap_or(PANEL_WIDTH.1),
            panel_height: prefs.panel_height.unwrap_or(PANEL_HEIGHT.1),
            canvas_revision: 0,
            importing: std::collections::BTreeSet::new(),
            publish_student: None,
            update: None,
            pipeline: None,
            service: None,
            courses: Vec::new(),
            selected: None,
            jobs: BTreeMap::new(),
            reviewing: None,
            review_order: Vec::new(),
            tab: AssignmentTab::Students,
            comparing: None,
            course_page: None,
            library_open: false,
            return_to: None,
            error: None,
            root: PathBuf::new(),
            revision: 0,
            show_setup: false,
            renaming: None,
            data_version: 0,
            toaster: cx.new(|_| Toaster::default()),
            confirming: None,
            drafting: std::collections::BTreeSet::new(),
            similarity_checking: std::collections::BTreeSet::new(),
            course_checks: BTreeMap::new(),
            check_failures: BTreeMap::new(),
            course_tab: CourseTab::default(),
        };
        // TATA_WORKSPACE (shared with the CLI) wins over the remembered folder.
        let from_env = std::env::var_os("TATA_WORKSPACE").map(PathBuf::from);
        let prefs = Preferences::load();
        let root = from_env.or(prefs.workspace).unwrap_or_else(|| {
            directories::UserDirs::new()
                .map_or_else(|| PathBuf::from("TATA"), |d| d.home_dir().join("TATA"))
        });
        state.open_workspace(root, cx);
        // First run: nothing imported yet, so start in setup.
        state.show_setup = state.courses.is_empty();
        Self::watch_store(cx);
        if tata_update::enabled() {
            Self::check_for_update(cx);
        }
        state
    }

    /// Shows a failed action in a toast (the page stays as it is).
    pub fn fail(&self, message: &str, cx: &mut Context<Self>) {
        self.toast(
            Toast::new("That did not work")
                .body(message.to_owned())
                .severity(Severity::Danger),
            cx,
        );
    }

    pub fn toast(&self, toast: Toast, cx: &mut Context<Self>) {
        self.toaster.update(cx, |t, cx| {
            t.push(toast, cx);
        });
    }

    /// Changes display preferences and remembers them.
    pub fn set_display(&mut self, change: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) {
        let mut prefs = Preferences::load();
        change(&mut prefs);
        prefs.save();
        self.appearance = prefs.appearance;
        self.ui_scale = prefs.ui_scale;
        self.density = prefs.density;
        cx.notify();
    }

    /// Sets the sidebar width, panel width or stacked panel height while
    /// dragging (clamped); `save` remembers them once the drag ends.
    pub fn set_widths(
        &mut self,
        sidebar: Option<f32>,
        panel: Option<f32>,
        height: Option<f32>,
        save: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(w) = sidebar {
            self.sidebar_width = w.clamp(SIDEBAR_WIDTH.0, SIDEBAR_WIDTH.2);
        }
        if let Some(w) = panel {
            self.panel_width = w.clamp(PANEL_WIDTH.0, PANEL_WIDTH.2);
        }
        if let Some(h) = height {
            self.panel_height = h.clamp(PANEL_HEIGHT.0, PANEL_HEIGHT.2);
        }
        if save {
            let mut prefs = Preferences::load();
            prefs.sidebar_width = Some(self.sidebar_width);
            prefs.panel_width = Some(self.panel_width);
            prefs.panel_height = Some(self.panel_height);
            prefs.save();
        }
        cx.notify();
    }

    /// Folds or unfolds a course in the sidebar, and remembers it.
    pub fn toggle_course(&mut self, course_id: u64, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&course_id) {
            self.collapsed.insert(course_id);
        }
        let mut prefs = Preferences::load();
        prefs.collapsed_courses.clone_from(&self.collapsed);
        prefs.save();
        cx.notify();
    }

    /// Opens Settings at `section`.
    pub fn open_settings(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        self.leave_page();
        self.settings = Some(section);
        self.library_open = false;
        self.show_setup = false;
        cx.notify();
    }

    /// Puts the open course page aside for Settings, the Library, or Setup,
    /// so shortcuts do not act on it unseen and closing them returns to it.
    const fn leave_page(&mut self) {
        if self.settings.is_none() && !self.library_open && !self.show_setup {
            self.return_to = Some(Place {
                selected: self.selected,
                reviewing: self.reviewing,
                comparing: self.comparing,
                course_page: self.course_page,
            });
        }
        self.selected = None;
        self.reviewing = None;
        self.comparing = None;
        self.course_page = None;
    }

    /// Closes Settings, the Library, and Setup, back to the page before.
    fn return_to_page(&mut self, cx: &mut Context<Self>) {
        self.settings = None;
        self.library_open = false;
        self.show_setup = false;
        if let Some(place) = self.return_to.take() {
            self.selected = place.selected;
            self.reviewing = place.reviewing;
            self.comparing = place.comparing;
            self.course_page = place.course_page;
        }
        cx.notify();
    }

    /// Checks for a newer release now (from About), reporting every outcome.
    pub fn check_for_update_now(&mut self, cx: &mut Context<Self>) {
        self.update = Some(UpdateState::Checking);
        cx.notify();
        run_io(
            cx,
            tata_update::check(tata_update::App::Desktop, env!("CARGO_PKG_VERSION")),
            |state: &mut Self, result, cx| {
                state.update = Some(match result {
                    Ok(tata_update::Check::Available {
                        latest,
                        installable,
                        ..
                    }) => UpdateState::Available {
                        latest,
                        installable,
                    },
                    Ok(tata_update::Check::UpToDate { .. }) => UpdateState::Current,
                    Err(e) => UpdateState::Failed {
                        message: e.to_string(),
                    },
                });
                cx.notify();
            },
        );
    }

    /// Asks GitHub for a newer release (once, in the background).
    fn check_for_update(cx: &Context<Self>) {
        run_io(
            cx,
            tata_update::check(tata_update::App::Desktop, env!("CARGO_PKG_VERSION")),
            |state: &mut Self, result, cx| match result {
                Ok(tata_update::Check::Available {
                    latest,
                    installable,
                    ..
                }) => {
                    state.update = Some(UpdateState::Available {
                        latest,
                        installable,
                    });
                    cx.notify();
                }
                Ok(tata_update::Check::UpToDate { .. }) => {}
                // Offline or rate-limited: try again next launch.
                Err(e) => tracing::debug!("update check: {e}"),
            },
        );
    }

    /// Installs the available release with the official installer. Only the
    /// program files change; the workspace is untouched.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        let Some(UpdateState::Available { latest, .. }) = self.update.clone() else {
            return;
        };
        self.update = Some(UpdateState::Installing { latest });
        cx.notify();
        run_io(
            cx,
            tata_update::install(tata_update::App::Desktop),
            |state: &mut Self, result, cx| {
                state.update = Some(match result {
                    Ok(version) => UpdateState::Installed { version },
                    Err(e) => UpdateState::Failed {
                        message: e.to_string(),
                    },
                });
                cx.notify();
            },
        );
    }

    /// Polls the store's change counter so edits and runs from the CLI or an
    /// MCP agent show up here within a second.
    fn watch_store(cx: &Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let alive = this.update(cx, |state, cx| {
                    let Some(version) = state
                        .pipeline
                        .as_ref()
                        .and_then(|p| p.store.data_version().ok())
                    else {
                        return;
                    };
                    if version != state.data_version {
                        state.data_version = version;
                        state.revision += 1;
                        state.reload(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// The front end running this assignment, when it is not this window.
    pub fn running_elsewhere(&self, assignment_id: u64) -> Option<tata_core::store::Source> {
        if self.is_running(assignment_id) {
            return None;
        }
        self.pipeline
            .as_ref()?
            .store
            .run_lock(assignment_id)
            .ok()
            .flatten()
            .map(|lock| lock.source)
    }

    /// Opens Setup, or closes it back to the page before.
    pub fn open_setup(&mut self, open: bool, cx: &mut Context<Self>) {
        if !open {
            self.return_to_page(cx);
            return;
        }
        self.leave_page();
        self.show_setup = true;
        self.settings = None;
        self.library_open = false;
        cx.notify();
    }

    /// Imports Canvas assignments the way the CLI and MCP do, one after the
    /// other: Canvas is asked for the course and assignment, then the
    /// folders are created.
    pub fn import(&mut self, keys: Vec<tata_service::AssignmentKey>, cx: &mut Context<Self>) {
        let fresh = keys
            .into_iter()
            .filter(|key| self.importing.insert(key.assignment_id))
            .collect();
        cx.notify();
        self.import_next(fresh, cx);
    }

    /// Imports a discussion topic no assignment grades (graded here, never
    /// published).
    pub fn import_topic(&mut self, course_id: u64, topic_id: u64, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.importing.insert(topic_id) {
            return;
        }
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .import_topic(course_id, topic_id)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |state: &mut Self, result, cx| {
                state.importing.remove(&topic_id);
                if let Err(e) = result {
                    state.fail(&e, cx);
                }
                state.reload(cx);
            },
        );
    }

    fn import_next(&self, mut keys: VecDeque<tata_service::AssignmentKey>, cx: &Context<Self>) {
        let Some(key) = keys.pop_front() else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        run_io(
            cx,
            async move {
                service
                    .import_assignment(key)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |state: &mut Self, result, cx| {
                state.importing.remove(&key.assignment_id);
                if let Err(e) = result {
                    state.fail(&e, cx);
                }
                state.reload(cx);
                state.import_next(keys, cx);
            },
        );
    }

    /// Opens (creating if needed) a workspace and remembers it.
    pub fn open_workspace(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root.clone_from(&root);
        let opened = Workspace::init(&root)
            .map_err(anyhow::Error::from)
            .and_then(|ws| {
                Ok(Pipeline::open(
                    ws,
                    Arc::new(KeyringSecrets),
                    tata_core::store::Source::Gui,
                )?)
            });
        match opened {
            Ok(pipeline) => {
                if std::env::var_os("TATA_WORKSPACE").is_none() {
                    let mut prefs = Preferences::load();
                    prefs.workspace = Some(root);
                    prefs.save();
                }
                self.service = Some(Service::new(pipeline.clone()));
                self.pipeline = Some(pipeline);
                self.error = None;
                self.reload(cx);
            }
            Err(e) => self.error = Some(format!("Could not open {}: {e:#}", root.display())),
        }
        cx.notify();
    }

    /// Asks for a folder and works there from now on.
    pub fn pick_workspace(cx: &Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Use as workspace".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |s, cx| s.change_workspace(path, cx));
            }
        })
        .detach();
    }

    /// Closes this workspace and opens the one in `root` (a new one when the
    /// folder is empty).
    fn change_workspace(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if root == self.root {
            return;
        }
        let busy = self.jobs.values().any(|j| j.running)
            || !self.importing.is_empty()
            || !self.drafting.is_empty()
            || !self.similarity_checking.is_empty()
            || !self.course_checks.is_empty();
        if busy {
            self.fail(
                "TATA is still working here. Wait for it, or stop it first.",
                cx,
            );
            return;
        }
        // Starter files must not land among someone's documents.
        if !usable_workspace(&root) {
            self.fail(
                "That folder has other files in it. Choose a TATA workspace or an empty folder.",
                cx,
            );
            return;
        }
        self.pipeline = None;
        self.service = None;
        self.courses.clear();
        self.jobs.clear();
        self.check_failures.clear();
        self.settings = None;
        self.library_open = false;
        self.selected = None;
        self.reviewing = None;
        self.review_order.clear();
        self.comparing = None;
        self.course_page = None;
        self.return_to = None;
        self.renaming = None;
        self.publish_student = None;
        self.revision += 1;
        self.canvas_revision += 1;
        self.open_workspace(root, cx);
        self.show_setup = self.pipeline.is_some() && self.courses.is_empty();
        cx.notify();
    }

    /// Opens the workspace again after a problem.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if self.pipeline.is_some() {
            self.reload(cx);
        } else {
            self.open_workspace(self.root.clone(), cx);
        }
    }

    /// The workspace folder.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Re-reads courses and assignments from disk.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(pipeline) = &self.pipeline else {
            return;
        };
        let ws = &pipeline.workspace;
        let result = ws.courses().and_then(|courses| {
            courses
                .into_iter()
                .map(|course| {
                    let mut assignments = ws.assignments(&course)?;
                    // "2.08 Lab" before "10.07 Lab".
                    assignments.sort_by_cached_key(|a| natural_key(&a.name));
                    Ok(CourseNode {
                        course,
                        assignments,
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        });
        match result {
            Ok(courses) => {
                self.courses = courses;
                // Whatever was wrong has been put right.
                self.error = None;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        cx.notify();
    }

    /// The current name of a rename target.
    pub fn name_of(&self, target: RenameTarget) -> Option<String> {
        let (course_id, assignment_id) = match target {
            RenameTarget::Course(c) => (c, None),
            RenameTarget::Assignment(c, a) => (c, Some(a)),
        };
        let node = self.courses.iter().find(|n| n.course.id == course_id)?;
        Some(match assignment_id {
            None => node.course.name.clone(),
            Some(a) => node.assignments.iter().find(|x| x.id == a)?.name.clone(),
        })
    }

    /// What is open that can be renamed: the assignment, else the course.
    pub const fn rename_target(&self) -> Option<RenameTarget> {
        match (self.selected, self.course_page) {
            (Some((c, a)), _) => Some(RenameTarget::Assignment(c, a)),
            (None, Some(c)) => Some(RenameTarget::Course(c)),
            _ => None,
        }
    }

    /// Up one level: out of Settings, the Library, or Setup to the page
    /// before, out of a review or comparison, then from a page to its
    /// course, then to the start.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        if self.settings.is_some() || self.library_open || self.show_setup {
            self.return_to_page(cx);
            return;
        }
        if self.reviewing.is_some() {
            self.reviewing = None;
        } else if self.comparing.is_some() {
            self.comparing = None;
        } else if let Some((course_id, _)) = self.selected {
            self.selected = None;
            self.course_page = Some(course_id);
        } else {
            self.course_page = None;
        }
        cx.notify();
    }

    /// Opens the next (`forward`) or previous assignment in sidebar order,
    /// skipping folded courses.
    pub fn step_assignment(&mut self, forward: bool, cx: &mut Context<Self>) {
        let order: Vec<(u64, u64)> = self
            .courses
            .iter()
            .filter(|n| !self.collapsed.contains(&n.course.id))
            .flat_map(|n| n.assignments.iter().map(|a| (a.course_id, a.id)))
            .collect();
        if order.is_empty() {
            return;
        }
        let at = self
            .selected
            .and_then(|s| order.iter().position(|x| *x == s));
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => order.len() - 1,
            (Some(i), true) => (i + 1) % order.len(),
            (Some(i), false) => (i + order.len() - 1) % order.len(),
        };
        let (course_id, assignment_id) = order[next];
        self.select(course_id, assignment_id, cx);
    }

    /// Opens (or closes, with `None`) the rename dialog.
    pub fn start_rename(&mut self, target: Option<RenameTarget>, cx: &mut Context<Self>) {
        self.renaming = target;
        cx.notify();
    }

    /// Renames a course or assignment in TATA (Canvas keeps its names).
    pub fn rename(&mut self, target: RenameTarget, name: &str, cx: &mut Context<Self>) {
        let Some(service) = &self.service else { return };
        let result = match target {
            RenameTarget::Course(c) => service.rename_course(c, name),
            RenameTarget::Assignment(c, a) => service.rename_assignment(
                tata_service::AssignmentKey {
                    course_id: c,
                    assignment_id: a,
                },
                name,
            ),
        };
        if let Err(e) = result {
            self.fail(&e.to_string(), cx);
        }
        self.renaming = None;
        self.reload(cx);
    }

    /// Takes a course or assignment out of TATA; importing it again brings it
    /// back.
    pub fn remove(&mut self, target: RenameTarget, cx: &mut Context<Self>) {
        let Some(service) = &self.service else { return };
        let name = self.name_of(target).unwrap_or_default();
        let result = match target {
            RenameTarget::Course(c) => service.remove_course(c),
            RenameTarget::Assignment(c, a) => service.remove_assignment(AssignmentKey {
                course_id: c,
                assignment_id: a,
            }),
        };
        match result {
            Ok(_) => {
                self.reviewing = None;
                self.comparing = None;
                self.selected = None;
                self.course_page = match target {
                    RenameTarget::Course(_) => None,
                    RenameTarget::Assignment(c, _) => Some(c),
                };
                self.toast(
                    Toast::new(format!("Removed {name}"))
                        .body("Import it again to get it back, grades included.")
                        .severity(Severity::Success),
                    cx,
                );
            }
            Err(e) => self.fail(&e.to_string(), cx),
        }
        self.revision += 1;
        self.reload(cx);
    }

    pub fn selected_assignment(&self) -> Option<&Assignment> {
        let (course_id, assignment_id) = self.selected?;
        self.courses
            .iter()
            .find(|c| c.course.id == course_id)?
            .assignments
            .iter()
            .find(|a| a.id == assignment_id)
    }

    pub fn select(&mut self, course_id: u64, assignment_id: u64, cx: &mut Context<Self>) {
        self.settings = None;
        // Never hide the open assignment in a folded course.
        if self.collapsed.contains(&course_id) {
            self.toggle_course(course_id, cx);
        }
        self.selected = Some((course_id, assignment_id));
        self.reviewing = None;
        self.review_order.clear();
        self.comparing = None;
        self.course_page = None;
        self.library_open = false;
        self.show_setup = false;
        cx.notify();
    }

    /// Opens the library of rubrics, prompts, and providers.
    pub fn open_library(&mut self, cx: &mut Context<Self>) {
        self.leave_page();
        self.settings = None;
        self.library_open = true;
        self.show_setup = false;
        cx.notify();
    }

    /// Opens a course's overview (repeat overlap across assignments).
    pub fn open_course(&mut self, course_id: u64, cx: &mut Context<Self>) {
        self.settings = None;
        self.library_open = false;
        self.course_page = Some(course_id);
        self.selected = None;
        self.reviewing = None;
        self.comparing = None;
        self.show_setup = false;
        cx.notify();
    }

    /// Jumps to one assignment's side-by-side comparison of a pair.
    pub fn open_pair(
        &mut self,
        course_id: u64,
        assignment_id: u64,
        pair: (u64, u64),
        cx: &mut Context<Self>,
    ) {
        self.select(course_id, assignment_id, cx);
        self.tab = AssignmentTab::Similarity;
        self.comparing = Some(pair);
        cx.notify();
    }

    pub fn set_tab(&mut self, tab: AssignmentTab, cx: &mut Context<Self>) {
        self.tab = tab;
        self.comparing = None;
        cx.notify();
    }

    /// Writes every effective grade to `export/` and the class report to
    /// `logs/`, then opens the export folder.
    pub fn export(&self, assignment: &Assignment, cx: &mut Context<Self>) {
        let Some(service) = &self.service else {
            return;
        };
        let key = tata_service::AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let done = service
            .export_grades(key)
            .and_then(|manifest| service.write_analysis(key).map(|_| manifest));
        match done {
            Ok(manifest) => {
                let skipped = if manifest.skipped > 0 {
                    format!(" {} not current, left out.", manifest.skipped)
                } else {
                    String::new()
                };
                self.toast(
                    Toast::new(format!("Exported {} grade(s)", manifest.students))
                        .body(format!(
                            "grades.csv opens in a spreadsheet{}; the class report is in \
                             logs/meta_analysis.md.{skipped}",
                            if manifest.quiz_questions {
                                ", and quiz-questions.csv has each question's points and comment"
                            } else {
                                ""
                            }
                        ))
                        .severity(Severity::Success),
                    cx,
                );
                cx.open_with_system(&assignment.dir.join("export"));
            }
            Err(e) => self.fail(&e.to_string(), cx),
        }
    }

    /// Leaves the review for the Publish tab, narrowed to one student.
    pub fn publish_one(&mut self, student_id: u64, cx: &mut Context<Self>) {
        let Some((_, assignment)) = self.selected else {
            return;
        };
        self.reviewing = None;
        self.publish_student = Some((assignment, student_id));
        self.set_tab(AssignmentTab::Publish, cx);
    }

    /// Opens (or, with `None`, closes) a side-by-side comparison.
    pub fn compare(&mut self, pair: Option<(u64, u64)>, cx: &mut Context<Self>) {
        self.comparing = pair;
        cx.notify();
    }

    /// Recomputes similarity for the open assignment, off the UI thread.
    pub fn check_similarity(&mut self, cx: &mut Context<Self>) {
        let (Some(service), Some((course_id, assignment_id))) =
            (self.service.clone(), self.selected)
        else {
            return;
        };
        if !self.similarity_checking.insert(assignment_id) {
            return;
        }
        cx.notify();
        let key = AssignmentKey {
            course_id,
            assignment_id,
        };
        run_io(
            cx,
            async move { blocking(move || service.check_similarity(key).map(|_| ())).await },
            move |state: &mut Self, result, cx| {
                state.similarity_checking.remove(&assignment_id);
                if let Err(e) = result {
                    state.fail(&e, cx);
                }
                state.revision += 1;
                cx.notify();
            },
        );
    }

    /// Checks similarity on every assignment of a course, one at a time off
    /// the UI thread, reporting progress in `course_checks`.
    pub fn check_course(&mut self, course_id: u64, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if self.course_checks.contains_key(&course_id) {
            return;
        }
        let assignments: Vec<(u64, String)> = self
            .courses
            .iter()
            .find(|n| n.course.id == course_id)
            .map_or_else(Vec::new, |n| {
                n.assignments
                    .iter()
                    .map(|a| (a.id, a.name.clone()))
                    .collect()
            });
        self.course_checks.insert(
            course_id,
            CourseCheck {
                done: 0,
                total: assignments.len(),
                current: String::new(),
            },
        );
        cx.notify();
        let handle = Runtime::handle(cx);
        cx.spawn(async move |this, cx| {
            let mut failed = 0;
            for (done, (assignment_id, name)) in assignments.iter().enumerate() {
                let alive = this.update(cx, |s, cx| {
                    if let Some(c) = s.course_checks.get_mut(&course_id) {
                        c.done = done;
                        c.current.clone_from(name);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
                let service = service.clone();
                let key = AssignmentKey {
                    course_id,
                    assignment_id: *assignment_id,
                };
                let result =
                    blocking_on(&handle, move || service.check_similarity(key).map(|_| ())).await;
                failed += usize::from(result.is_err());
                let _ = this.update(cx, |s, cx| {
                    match result {
                        Ok(()) => s.check_failures.remove(assignment_id),
                        Err(e) => s.check_failures.insert(*assignment_id, e),
                    };
                    // Results appear as they come in.
                    s.revision += 1;
                    cx.notify();
                });
            }
            let _ = this.update(cx, |s, cx| {
                s.course_checks.remove(&course_id);
                let checked = assignments.len() - failed;
                s.toast(
                    Toast::new(format!("Checked {checked} assignment(s)"))
                        .body(if failed == 0 {
                            "Every assignment is included.".to_owned()
                        } else {
                            format!(
                                "{failed} could not be checked; see Not included (hover for why)."
                            )
                        })
                        .severity(if failed == 0 {
                            Severity::Success
                        } else {
                            Severity::Warning
                        }),
                    cx,
                );
                s.revision += 1;
                cx.notify();
            });
        })
        .detach();
    }

    /// Grades the assignment with its Canvas rubric (the model writes the
    /// notes Canvas leaves out).
    pub fn import_canvas_rubric(&mut self, assignment: &Assignment, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.drafting.insert(assignment.id) {
            return;
        }
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let id = assignment.id;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .import_canvas_rubric(key, &tata_service::ImportRubricOptions::default())
                    .await
                    .map_err(|e| e.to_string())
            },
            move |state: &mut Self, result, cx| {
                state.drafting.remove(&id);
                match result {
                    Ok(done) => state.toast(import_toast(&done), cx),
                    Err(e) => state.fail(&e, cx),
                }
                state.revision += 1;
                cx.notify();
            },
        );
    }

    /// Links the assignment's rubric to the matching Canvas rubric.
    pub fn link_canvas_rubric(&mut self, assignment: &Assignment, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        run_io(
            cx,
            async move {
                service
                    .link_canvas_rubric(key)
                    .await
                    .map_err(|e| e.to_string())
            },
            |state: &mut Self, result, cx| {
                match result {
                    Ok(info) => state.toast(
                        Toast::new("Linked to the Canvas rubric")
                            .body(format!(
                                "Publishing posts to “{}” on Canvas, criterion by criterion.",
                                info.title
                            ))
                            .severity(Severity::Success),
                        cx,
                    ),
                    Err(e) => state.fail(&e, cx),
                }
                state.revision += 1;
                cx.notify();
            },
        );
    }

    /// Has the model write notes for criteria that have none.
    pub fn fill_rubric_notes(&mut self, assignment: &Assignment, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if !self.drafting.insert(assignment.id) {
            return;
        }
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let id = assignment.id;
        cx.notify();
        run_io(
            cx,
            async move {
                service
                    .fill_rubric_notes(key)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |state: &mut Self, result, cx| {
                state.drafting.remove(&id);
                match result {
                    Ok(done) => state.toast(import_toast(&done), cx),
                    Err(e) => state.fail(&e, cx),
                }
                state.revision += 1;
                cx.notify();
            },
        );
    }

    /// Has the assignment's model draft a rubric from its instructions
    /// (minutes on a local model), saves it to the library under a new
    /// name, and chooses it for the assignment.
    pub fn draft_rubric(&mut self, assignment: &Assignment, cx: &mut Context<Self>) {
        let (Some(service), Some(pipeline)) = (self.service.clone(), &self.pipeline) else {
            return;
        };
        if !self.drafting.insert(assignment.id) {
            return;
        }
        let taken = pipeline
            .workspace
            .library_names(tata_core::workspace::LibraryKind::Rubric)
            .unwrap_or_default();
        let base: String = assignment
            .name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .split('-')
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("-");
        let base = format!("{} draft", if base.is_empty() { "rubric" } else { &base });
        let name = (1..=taken.len() + 1)
            .map(|n| {
                if n == 1 {
                    base.clone()
                } else {
                    format!("{base} {n}")
                }
            })
            .find(|n| !taken.contains(n))
            .unwrap_or(base);
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let id = assignment.id;
        let quiz = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });
        if !quiz {
            self.toast(
                Toast::new("Drafting a rubric")
                    .body("The model reads the instructions; this can take a few minutes."),
                cx,
            );
        }
        cx.notify();
        run_io(
            cx,
            async move {
                let draft = service
                    .draft_rubric(key, Some(&name))
                    .await
                    .map_err(|e| e.to_string())?;
                service
                    .set_grading_setup(
                        key,
                        &tata_service::SettingsPatch {
                            rubric: Some(name.clone()),
                            ..tata_service::SettingsPatch::default()
                        },
                    )
                    .map_err(|e| e.to_string())?;
                Ok::<_, String>((name, draft.unstated))
            },
            move |state: &mut Self, result, cx| {
                state.drafting.remove(&id);
                match result {
                    Ok((name, unstated)) => {
                        let mut body = if quiz {
                            format!(
                                "Saved as '{name}' and chosen: one criterion per question, worth \
                                 its points on Canvas. Write reference answers on the Questions \
                                 tab, and adjust criteria in the Library."
                            )
                        } else {
                            format!(
                                "Saved as '{name}' and chosen for this assignment. Review it in \
                                 the Library before grading."
                            )
                        };
                        if !unstated.is_empty() {
                            body.push_str(" Left to students' choice: ");
                            body.push_str(&unstated.join("; "));
                            body.push('.');
                        }
                        state.toast(
                            Toast::new(if quiz {
                                "Rubric made"
                            } else {
                                "Rubric drafted"
                            })
                            .body(body)
                            .severity(Severity::Success),
                            cx,
                        );
                    }
                    Err(e) => state.fail(&e, cx),
                }
                state.revision += 1;
                state.reload(cx);
            },
        );
    }

    /// Opens an assignment's Similarity tab.
    pub fn open_similarity(&mut self, course_id: u64, assignment_id: u64, cx: &mut Context<Self>) {
        self.select(course_id, assignment_id, cx);
        self.tab = AssignmentTab::Similarity;
        cx.notify();
    }

    /// Asks for a starter template file for the open assignment's
    /// similarity check.
    pub fn pick_template(cx: &Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as template".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |s, cx| s.set_template(Some(&path), cx));
            }
        })
        .detach();
    }

    /// Sets (or with `None` removes) the open assignment's starter template.
    pub fn set_template(&mut self, path: Option<&std::path::Path>, cx: &mut Context<Self>) {
        let (Some(service), Some((course_id, assignment_id))) = (&self.service, self.selected)
        else {
            return;
        };
        let key = AssignmentKey {
            course_id,
            assignment_id,
        };
        match service.set_similarity_template(key, path) {
            Ok(report) => self.toast(
                match report.template {
                    Some(t) => Toast::new("Template set")
                        .body(format!("Text from {t} no longer counts as copying."))
                        .severity(Severity::Success),
                    None => Toast::new("Template removed"),
                },
                cx,
            ),
            Err(e) => self.fail(&e.to_string(), cx),
        }
        self.revision += 1;
        cx.notify();
    }

    /// Opens a student from a list; previous and next follow that list.
    pub fn review_in(&mut self, student_id: u64, order: &[u64], cx: &mut Context<Self>) {
        self.review_order = order.to_vec();
        self.review(Some(student_id), cx);
    }

    /// Opens (or, with `None`, closes) a student's grade for review.
    pub fn review(&mut self, student_id: Option<u64>, cx: &mut Context<Self>) {
        self.reviewing = student_id;
        cx.notify();
    }

    /// Sets the TA's rating for one criterion (the model's own rating
    /// restores it; an edited feedback stays). Whether it was saved.
    pub fn set_rating(
        &mut self,
        key: AssignmentKey,
        student_id: u64,
        criterion: &str,
        rating: String,
        cx: &mut Context<Self>,
    ) -> bool {
        // What it was, so the change can be taken back.
        let before = self.service.as_ref().and_then(|service| {
            let grade = service.grade(key, student_id).ok()?;
            let c = grade
                .criteria
                .into_iter()
                .find(|c| c.criterion == criterion)?;
            (c.rating != rating).then(|| {
                let title = format!("{}: {} → {rating}", c.name, c.rating);
                (title, c.rating, grade.name)
            })
        });
        let saved = self.edit_grade(
            key,
            student_id,
            &OverrideRequest {
                criterion: criterion.to_owned(),
                rating: Some(rating),
                ..OverrideRequest::default()
            },
            cx,
        );
        if let Some((title, previous, student)) = before
            && saved
        {
            let state = cx.entity();
            let criterion = criterion.to_owned();
            self.toast(
                Toast::new(title).body(student).undo(move |_, cx| {
                    let criterion = criterion.clone();
                    let previous = previous.clone();
                    state.update(cx, |s, cx| {
                        s.edit_grade(
                            key,
                            student_id,
                            &OverrideRequest {
                                criterion,
                                rating: Some(previous),
                                ..OverrideRequest::default()
                            },
                            cx,
                        );
                    });
                }),
                cx,
            );
        }
        saved
    }

    /// Sets the TA's feedback for one criterion (the model's own text
    /// restores it; an edited rating stays). Whether it was saved.
    pub fn set_feedback(
        &mut self,
        key: AssignmentKey,
        student_id: u64,
        criterion: &str,
        feedback: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.edit_grade(
            key,
            student_id,
            &OverrideRequest {
                criterion: criterion.to_owned(),
                feedback: Some(feedback),
                ..OverrideRequest::default()
            },
            cx,
        )
    }

    /// Marks a student's grade reviewed, or not.
    pub fn set_reviewed(
        &mut self,
        key: AssignmentKey,
        student_id: u64,
        reviewed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = &self.service else {
            return;
        };
        if let Err(e) = service.set_reviewed(key, student_id, reviewed) {
            self.fail(&e.to_string(), cx);
        }
        self.revision += 1;
        cx.notify();
    }

    fn edit_grade(
        &mut self,
        key: AssignmentKey,
        student_id: u64,
        request: &OverrideRequest,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(service) = &self.service else {
            return false;
        };
        let result = service.set_override(key, student_id, request);
        if let Err(e) = &result {
            self.fail(&e.to_string(), cx);
        }
        self.revision += 1;
        cx.notify();
        result.is_ok()
    }

    pub fn is_running(&self, assignment_id: u64) -> bool {
        self.jobs.get(&assignment_id).is_some_and(|j| j.running)
    }

    /// Starts `stages` for an assignment in the background.
    pub fn run(&mut self, assignment: &Assignment, stages: Vec<Stage>, cx: &mut Context<Self>) {
        self.run_checked(assignment, stages, tata_pipeline::GradeScope::default(), cx);
    }

    /// Asks before `run`: the dialog shows `confirm`'s question, and its yes
    /// runs it. A newer question replaces an unanswered one.
    pub fn ask(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        self.confirming = Some(confirm);
        cx.notify();
    }

    /// The TA's answer to the open question.
    pub fn answer(&mut self, yes: bool, cx: &mut Context<Self>) {
        if let Some(confirm) = self.confirming.take()
            && yes
        {
            (confirm.run)(self, cx);
        }
        cx.notify();
    }

    /// Runs, but first asks when grading would send many students (or, when
    /// forced, everyone) to the model.
    fn run_checked(
        &mut self,
        assignment: &Assignment,
        stages: Vec<Stage>,
        scope: tata_pipeline::GradeScope,
        cx: &mut Context<Self>,
    ) {
        let grades = stages.contains(&Stage::Grade);
        let single = !scope.students.is_empty();
        let cost = (grades && !single)
            .then(|| self.grading_cost(assignment, scope.force))
            .flatten()
            .filter(|cost| cost.students >= if scope.force { 2 } else { ASK_FROM });
        let Some(cost) = cost else {
            self.run_scoped(assignment, stages, scope, cx);
            return;
        };
        let target = assignment.clone();
        let label = format!("Grade {} students", cost.students);
        self.ask(
            Confirm {
                title: if scope.force {
                    format!("Grade all {} students again?", cost.students).into()
                } else {
                    format!("Grade {} students?", cost.students).into()
                },
                message: cost.message(scope.force).into(),
                label: label.into(),
                run: std::rc::Rc::new(move |s, cx| {
                    s.run_scoped(&target, stages.clone(), scope.clone(), cx);
                }),
            },
            cx,
        );
    }

    /// How many students grading would send to the model, and with what.
    fn grading_cost(&self, assignment: &Assignment, force: bool) -> Option<GradingCost> {
        use tata_service::StageState;
        let service = self.service.as_ref()?;
        let status = service
            .assignment_status(AssignmentKey {
                course_id: assignment.course_id,
                assignment_id: assignment.id,
            })
            .ok()?;
        let students = status
            .students
            .iter()
            .filter(|s| s.submitted || matches!(s.converted, StageState::Done { .. }))
            .filter(|s| force || !matches!(s.graded, StageState::Done { .. }))
            .count();
        let provider = status.grading.provider.as_deref().and_then(|name| {
            let ws = &self.pipeline.as_ref()?.workspace;
            ws.provider(name).ok().map(|p| (name.to_owned(), p))
        });
        let (model, local) = provider.map_or_else(
            || ("the chosen model".to_owned(), false),
            |(name, p)| {
                let local = ["localhost", "127.0.0.1", "[::1]", "0.0.0.0"]
                    .iter()
                    .any(|host| p.base_url.contains(host));
                (format!("{} ({name})", p.model), local)
            },
        );
        let per_question = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });
        Some(GradingCost {
            students,
            model,
            local,
            per_question,
        })
    }

    /// Grades again even what has not changed: one student, or everyone.
    pub fn grade_again(
        &mut self,
        assignment: &Assignment,
        student: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let scope = tata_pipeline::GradeScope {
            force: student.is_none(),
            students: student.into_iter().collect(),
            unscored: false,
        };
        self.run_checked(assignment, vec![Stage::Grade, Stage::Score], scope, cx);
    }

    /// [`Self::run`] with grades forced or narrowed to one student.
    fn run_scoped(
        &mut self,
        assignment: &Assignment,
        stages: Vec<Stage>,
        scope: tata_pipeline::GradeScope,
        cx: &mut Context<Self>,
    ) {
        let Some(pipeline) = self.pipeline.clone() else {
            return;
        };
        if self.is_running(assignment.id) {
            return;
        }
        let stages_run = stages.clone();
        let job = Job::new();
        let cancel = job.cancel.clone();
        self.jobs.insert(assignment.id, job);
        cx.notify();

        let (tx, mut rx) = mpsc::unbounded::<Update>();
        let events = tx.clone();
        let sink: tata_pipeline::Sink = Arc::new(move |e| {
            let _ = events.unbounded_send(Update::Event(e));
        });
        let target = assignment.clone();
        Runtime::handle(cx).spawn(async move {
            let result = pipeline
                .run_stages_with(&stages, &target, scope, &cancel, &sink)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string());
            let _ = tx.unbounded_send(Update::Finished(result));
        });

        let id = assignment.id;
        let name = assignment.name.clone();
        let next = next_step(&stages_run);
        cx.spawn(async move |this, cx| {
            while let Some(update) = rx.next().await {
                let alive = this.update(cx, |state, cx| {
                    let mut finished = None;
                    if let Some(job) = state.jobs.get_mut(&id) {
                        match update {
                            Update::Event(event) => job.apply(event),
                            Update::Finished(result) => {
                                job.running = false;
                                job.error = result.err();
                                finished = Some((
                                    job.error.clone(),
                                    job.cancel.is_cancelled(),
                                    job.failed(),
                                ));
                            }
                        }
                    }
                    if let Some((error, stopped, failed)) = finished {
                        // Everything showing grades reads them again.
                        state.revision += 1;
                        state.canvas_revision += 1;
                        let toast = match (error, stopped) {
                            (Some(e), _) => Toast::new(format!("{name} stopped"))
                                .body(e)
                                .severity(Severity::Danger),
                            (None, true) => Toast::new(format!("{name} stopped")),
                            (None, false) if failed > 0 => Toast::new(format!(
                                "{name}: {failed} student{} failed",
                                if failed == 1 { "" } else { "s" }
                            ))
                            .body("Each row says why. Run all again retries only those.")
                            .severity(Severity::Warning),
                            (None, false) => Toast::new(format!("{name} is done"))
                                .body(next)
                                .severity(Severity::Success),
                        };
                        state.toast(toast, cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn cancel(&self, assignment_id: u64, cx: &mut Context<Self>) {
        if let Some(job) = self.jobs.get(&assignment_id) {
            job.cancel.cancel();
        }
        cx.notify();
    }
}

/// Sort key that puts numbers in numeric order ("2.08" before "10.07").
pub fn natural_key(name: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let (mut text, mut digits) = (String::new(), String::new());
    for ch in name.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if !digits.is_empty() {
                parts.push((
                    std::mem::take(&mut text),
                    digits.parse().unwrap_or(u64::MAX),
                ));
                digits.clear();
            }
            text.extend(ch.to_lowercase());
        }
    }
    parts.push((text, digits.parse().unwrap_or(0)));
    parts
}

/// Creates the state entity.
pub fn init(cx: &mut App) -> Entity<AppState> {
    cx.new(AppState::new)
}

/// Runs blocking `work` (CPU or disk) on the runtime's blocking pool.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, tata_service::ServiceError> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// [`blocking`], started from outside the runtime.
async fn blocking_on<T: Send + 'static>(
    handle: &tokio::runtime::Handle,
    work: impl FnOnce() -> Result<T, tata_service::ServiceError> + Send + 'static,
) -> Result<T, String> {
    handle
        .spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// Runs `work` on the tokio runtime and hands its result to `done` on the
/// UI thread (if the view still exists).
/// What an import or a fill did, for a toast.
fn import_toast(done: &tata_service::RubricImport) -> Toast {
    let mut body = Vec::new();
    if !done.filled.is_empty() {
        body.push(format!(
            "The model wrote notes for {}.",
            done.filled.join(", ")
        ));
    }
    if !done.without_notes.is_empty() {
        body.push(format!(
            "Still without notes: {}.",
            done.without_notes.join(", ")
        ));
    }
    body.extend(done.notes.iter().map(|n| {
        let mut chars = n.chars();
        chars.next().map_or_else(String::new, |c| {
            c.to_uppercase().chain(chars).collect::<String>() + "."
        })
    }));
    Toast::new(format!("Grading with “{}”", done.saved_as))
        .body(body.join(" "))
        .severity(Severity::Success)
}

pub fn run_io<V, T, F>(
    cx: &Context<V>,
    work: F,
    done: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) where
    V: 'static,
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    let (tx, rx) = futures::channel::oneshot::channel();
    Runtime::handle(cx).spawn(async move {
        let _ = tx.send(work.await);
    });
    cx.spawn(async move |this, cx| {
        if let Ok(value) = rx.await {
            let _ = this.update(cx, |view, cx| done(view, value, cx));
        }
    })
    .detach();
}

/// Grading this many students or more at once asks first.
const ASK_FROM: usize = 10;

/// An action that waits for a yes in the app's confirmation dialog.
pub struct Confirm {
    pub title: gpui_kit::SharedString,
    pub message: gpui_kit::SharedString,
    /// The confirming button's label, naming what it does.
    pub label: gpui_kit::SharedString,
    pub run: ConfirmedRun,
}

/// What a confirmation runs on yes.
pub type ConfirmedRun = std::rc::Rc<dyn Fn(&mut AppState, &mut Context<AppState>)>;

/// What a grading run would ask of the model.
struct GradingCost {
    students: usize,
    model: String,
    local: bool,
    /// A quiz may be graded one question at a time: a request per answer.
    per_question: bool,
}

impl GradingCost {
    fn message(&self, force: bool) -> String {
        let requests = if self.per_question {
            format!(
                "at least {} model requests (one per answered question, for a quiz graded by \
                 question)",
                self.students
            )
        } else {
            format!("about {} model requests", self.students)
        };
        let cost = if self.local {
            "On a local model this can take a long time."
        } else {
            "On a paid provider this is billed per request."
        };
        let kept = if force {
            " Everyone is graded again, even unchanged work; ratings and feedback you edited are \
             kept."
        } else {
            ""
        };
        format!("This sends {requests} to {}. {cost}{kept}", self.model)
    }
}

/// What to do after a run of `stages`, for the toast that says it is done.
fn next_step(stages: &[Stage]) -> &'static str {
    if stages.contains(&Stage::Grade) || stages.contains(&Stage::Score) {
        "Next: click a student to review their grade (M marks it reviewed, → goes on), then \
         send from the Publish tab (3)."
    } else if stages.contains(&Stage::Convert) {
        "Next: grade (G), or Run all."
    } else {
        "Next: convert and grade (Run all)."
    }
}

#[cfg(test)]
mod tests {
    use super::{Preferences, natural_key, usable_workspace};

    #[test]
    fn only_empty_folders_and_workspaces_can_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        assert!(usable_workspace(dir.path()));
        std::fs::write(dir.path().join("thesis.docx"), "").unwrap();
        assert!(!usable_workspace(dir.path()));
        std::fs::write(dir.path().join("tata.toml"), "").unwrap();
        assert!(usable_workspace(dir.path()));
        assert!(!usable_workspace(&dir.path().join("missing")));
    }

    #[test]
    fn interface_starts_at_full_size() {
        assert!((Preferences::default().ui_scale - 1.0).abs() < f32::EPSILON);
        // No saved zoom, and the 0 that earlier versions saved, read as 100 %.
        for text in ["", "ui_scale = 0.0", "ui_scale = 9.0"] {
            let prefs = Preferences::parse(text).unwrap();
            assert!((prefs.ui_scale - 1.0).abs() < f32::EPSILON, "{text:?}");
        }
        let prefs = Preferences::parse("ui_scale = 1.25").unwrap();
        assert!((prefs.ui_scale - 1.25).abs() < f32::EPSILON);
    }

    #[test]
    fn assignments_sort_naturally() {
        let mut names = ["10.07 Lab", "2.08 Lab", "1.10 Intro", "1.06 Intro", "Final"];
        names.sort_by_key(|n| natural_key(n));
        assert_eq!(
            names,
            ["1.06 Intro", "1.10 Intro", "2.08 Lab", "10.07 Lab", "Final"]
        );
    }

    #[test]
    fn the_cost_question_names_the_model_and_what_it_costs() {
        let cost = super::GradingCost {
            students: 57,
            model: "m (paid)".into(),
            local: false,
            per_question: false,
        };
        let text = cost.message(true);
        assert!(
            text.contains("about 57 model requests to m (paid)"),
            "{text}"
        );
        assert!(text.contains("billed") && text.contains("kept"), "{text}");
        let local = super::GradingCost {
            local: true,
            per_question: true,
            ..cost
        };
        let text = local.message(false);
        assert!(
            text.contains("at least 57") && text.contains("long time"),
            "{text}"
        );
        assert!(!text.contains("kept"), "{text}");
    }
}
