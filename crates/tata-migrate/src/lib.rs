//! Moves a TATA v1 data folder into a v2 workspace.
//!
//! What moves:
//! - the library: `rubrics/*.toml`, `prompt/*.md`, `providers/*.toml` (plus any
//!   other rubric or prompt an assignment points at);
//! - the Canvas address from v1's `.env` (never the token);
//! - every course and assignment: names, grading settings, instructions,
//!   submissions, the roster names from `alias.toml`, and the grades.
//!
//! Submissions are converted again by v2, and each v1 grade is then
//! *adopted*: recorded as current for the converted text, rubric, prompts, and
//! model, so running the assignment again keeps it instead of regrading.
//!
//! Nothing in the v1 folder is changed, and an assignment that already has
//! submissions in the workspace is left alone, so running it twice is safe.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use tata_core::{
    edit::{Array, TomlFile},
    score::{CriterionGrade, GradeResponse},
    store::{Source, Student},
    workspace::{Assignment, LibraryKind, Workspace},
};
use tata_pipeline::{EnvSecrets, Pipeline, Sink, Stage};
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum MigrateError {
    #[error(
        "{0} does not look like a TATA v1 data folder (no rubrics/, prompt/, or course folders)"
    )]
    NotV1(PathBuf),
    #[error("cannot read or write {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Workspace(#[from] tata_core::workspace::WorkspaceError),
    #[error(transparent)]
    Edit(#[from] tata_core::edit::EditError),
    #[error(transparent)]
    Store(#[from] tata_core::store::StoreError),
    #[error(transparent)]
    Pipeline(#[from] tata_pipeline::PipelineError),
}

type Result<T> = std::result::Result<T, MigrateError>;

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> MigrateError + '_ {
    move |source| MigrateError::Io {
        path: path.to_owned(),
        source,
    }
}

/// What a migration did (or, in a dry run, would do).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub dry_run: bool,
    pub canvas_url: Option<String>,
    pub library: Vec<LibraryItem>,
    pub courses: Vec<CourseReport>,
    /// Things the user should know or do next.
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LibraryItem {
    pub kind: &'static str,
    /// Name in the v2 library.
    pub name: String,
    pub outcome: LibraryOutcome,
    /// Validation problems (the item is copied anyway, to fix in the Library).
    pub problems: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LibraryOutcome {
    Copied,
    /// The workspace already has the same text under this name.
    AlreadyThere,
    /// The workspace has different text under the v1 name; the v1 version is
    /// added under this (new) name and its assignments point at it.
    Renamed,
}

#[derive(Clone, Debug, Serialize)]
pub struct CourseReport {
    pub id: u64,
    pub name: String,
    pub assignments: Vec<AssignmentReport>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AssignmentReport {
    pub id: u64,
    pub name: String,
    #[serde(flatten)]
    pub outcome: AssignmentOutcome,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AssignmentOutcome {
    Migrated {
        students: usize,
        files: usize,
        /// Grades kept (in a dry run: v1 grades found).
        grades: usize,
        /// v1 grades that could not be kept, and why (those students are
        /// graded again on the next run).
        regrade: Vec<(u64, String)>,
        /// Grading settings carried over, as `key = value`.
        settings: Vec<String>,
    },
    Skipped {
        reason: String,
    },
}

/// Migrates the v1 data folder `v1` into the workspace at `root` (created if
/// needed). `progress` receives one line per step.
pub async fn migrate(
    v1: &Path,
    root: &Path,
    dry_run: bool,
    progress: &(dyn Fn(&str) + Sync),
) -> Result<Report> {
    let courses = numeric_dirs(v1);
    if !v1.join("rubrics").is_dir() && !v1.join("prompt").is_dir() && courses.is_empty() {
        return Err(MigrateError::NotV1(v1.to_owned()));
    }
    let fresh = !root.join("tata.toml").is_file();
    let workspace = match (fresh, dry_run) {
        (true, true) => None,
        (true, false) => Some(Workspace::init(root)?),
        (false, _) => Some(Workspace::open(root)?),
    };
    let mut m = Migrator {
        v1: v1.to_owned(),
        root: root.to_owned(),
        dry_run,
        fresh,
        pipeline: match &workspace {
            Some(ws) if !dry_run => Some(Pipeline::open(
                ws.clone(),
                Arc::new(EnvSecrets),
                Source::Cli,
            )?),
            _ => None,
        },
        workspace,
        report: Report {
            dry_run,
            ..Report::default()
        },
        imported: HashMap::new(),
        aliases: Aliases::read(&v1.join("alias.toml")),
    };

    m.canvas()?;
    m.library()?;
    progress(&format!(
        "Library: {} item(s) ({} new)",
        m.report.library.len(),
        m.report
            .library
            .iter()
            .filter(|i| i.outcome != LibraryOutcome::AlreadyThere)
            .count()
    ));
    for (course_id, dir) in courses {
        let report = m.course(course_id, &dir, progress).await?;
        m.report.courses.push(report);
    }
    m.notes();
    Ok(m.report)
}

struct Migrator {
    v1: PathBuf,
    root: PathBuf,
    dry_run: bool,
    /// The workspace was created by this migration (its seeded library
    /// items give way to the v1 ones).
    fresh: bool,
    workspace: Option<Workspace>,
    pipeline: Option<Pipeline>,
    report: Report,
    /// v1 library file → its v2 name.
    imported: HashMap<PathBuf, String>,
    aliases: Aliases,
}

impl Migrator {
    fn library_path(&self, kind: LibraryKind, name: &str) -> PathBuf {
        if let Some(ws) = &self.workspace {
            return ws.library_path(kind, name);
        }
        let (dir, ext) = match kind {
            LibraryKind::Rubric => ("rubrics", "toml"),
            LibraryKind::Prompt => ("prompts", "md"),
            LibraryKind::Provider => ("providers", "toml"),
        };
        self.root
            .join("library")
            .join(dir)
            .join(format!("{name}.{ext}"))
    }

    /// The Canvas address from v1's `.env` (next to or above the data folder).
    fn canvas(&mut self) -> Result<()> {
        let env = [self.v1.join(".env"), self.v1.join("../.env")]
            .into_iter()
            .find(|p| p.is_file());
        let vars: HashMap<String, String> = env
            .and_then(|p| dotenvy::from_path_iter(p).ok())
            .into_iter()
            .flatten()
            .filter_map(std::result::Result::ok)
            .collect();
        if vars.contains_key("CANVAS_ACCESS_TOKEN") {
            self.report.notes.push(
                "Your Canvas token was not copied. Paste it in the app's Setup (it is kept in \
                 the system keyring), or set CANVAS_ACCESS_TOKEN in the workspace's .env for \
                 the CLI."
                    .to_owned(),
            );
        }
        let Some(url) = vars.get("CANVAS_BASE_URL").filter(|u| !u.is_empty()) else {
            return Ok(());
        };
        self.report.canvas_url = Some(url.clone());
        if let Some(ws) = &self.workspace
            && ws.canvas()?.base_url.is_none()
            && !self.dry_run
        {
            let mut file = TomlFile::open(self.root.join("tata.toml"))?;
            file.set("canvas", "base_url", url.as_str())?;
            file.save()?;
        }
        Ok(())
    }

    fn library(&mut self) -> Result<()> {
        for (kind, dir, ext) in [
            (LibraryKind::Rubric, "rubrics", "toml"),
            (LibraryKind::Prompt, "prompt", "md"),
            (LibraryKind::Provider, "providers", "toml"),
        ] {
            for path in files_with_ext(&self.v1.join(dir), ext) {
                self.import(kind, &path)?;
            }
        }
        Ok(())
    }

    /// Imports one v1 library file (once) and returns its v2 name.
    fn import(&mut self, kind: LibraryKind, path: &Path) -> Result<String> {
        if let Some(name) = self.imported.get(path) {
            return Ok(name.clone());
        }
        let text = std::fs::read_to_string(path).map_err(io_err(path))?;
        let stem = library_name(path);
        let mut name = stem.clone();
        let mut outcome = LibraryOutcome::Copied;
        for n in 1.. {
            let dest = self.library_path(kind, &name);
            match std::fs::read_to_string(&dest) {
                Err(_) => break,
                Ok(existing) if existing == text => {
                    outcome = LibraryOutcome::AlreadyThere;
                    break;
                }
                // A new workspace's seeded defaults give way to v1's.
                Ok(_) if self.fresh => break,
                Ok(_) => {
                    outcome = LibraryOutcome::Renamed;
                    name = if n == 1 {
                        format!("{stem}-v1")
                    } else {
                        format!("{stem}-v1-{n}")
                    };
                }
            }
        }
        if outcome != LibraryOutcome::AlreadyThere && !self.dry_run {
            let dest = self.library_path(kind, &name);
            write(&dest, text.as_bytes())?;
        }
        self.report.library.push(LibraryItem {
            kind: match kind {
                LibraryKind::Rubric => "rubric",
                LibraryKind::Prompt => "prompt",
                LibraryKind::Provider => "model",
            },
            name: name.clone(),
            outcome,
            problems: problems(kind, &name, &text),
        });
        self.imported.insert(path.to_owned(), name.clone());
        Ok(name)
    }

    async fn course(
        &mut self,
        course_id: u64,
        dir: &Path,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<CourseReport> {
        let course_aliases = self.aliases.under(&Aliases::read(&dir.join("alias.toml")));
        let name = course_aliases
            .name("course", course_id)
            .unwrap_or_else(|| format!("Course {course_id}"));
        let course = match &self.workspace {
            Some(ws) if !self.dry_run => Some(ws.add_course(course_id, &name)?),
            Some(ws) => ws.course(course_id).ok(),
            None => None,
        };
        let mut report = CourseReport {
            id: course_id,
            name: course.as_ref().map_or(name, |c| c.name.clone()),
            assignments: Vec::new(),
        };
        let mut roster = course_aliases.clone();
        let mut with_files = BTreeSet::new();
        for (assignment_id, adir) in numeric_dirs(dir) {
            let aliases = course_aliases.under(&Aliases::read(&adir.join("alias.toml")));
            roster = roster.under(&aliases);
            with_files.extend(raw_files(&adir.join("raw")).into_keys());
            let a = self
                .assignment(course.as_ref(), course_id, assignment_id, &adir, &aliases)
                .await?;
            progress(&format!(
                "{course_id}/{assignment_id} {}: {}",
                a.name,
                match &a.outcome {
                    AssignmentOutcome::Migrated {
                        students,
                        grades,
                        regrade,
                        ..
                    } => format!(
                        "{students} student(s), {grades} grade(s) kept{}",
                        if regrade.is_empty() {
                            String::new()
                        } else {
                            format!(", {} to regrade", regrade.len())
                        }
                    ),
                    AssignmentOutcome::Skipped { reason } => format!("skipped ({reason})"),
                }
            ));
            report.assignments.push(a);
        }
        self.roster(course_id, &roster, &with_files)?;
        Ok(report)
    }

    /// Adds roster names from `alias.toml` for students the workspace does
    /// not know yet (Canvas fills in the rest on the next fetch).
    fn roster(&self, course_id: u64, aliases: &Aliases, with_files: &BTreeSet<u64>) -> Result<()> {
        let Some(pipeline) = &self.pipeline else {
            return Ok(());
        };
        let known: BTreeSet<u64> = pipeline
            .store
            .students(course_id)?
            .into_iter()
            .map(|s| s.id)
            .collect();
        let names: BTreeMap<u64, String> = aliases
            .table("student")
            .map(|(id, name)| (id, name.to_owned()))
            .chain(with_files.iter().map(|id| (*id, format!("Student {id}"))))
            .fold(BTreeMap::new(), |mut acc, (id, name)| {
                acc.entry(id).or_insert(name);
                acc
            });
        let students: Vec<Student> = names
            .iter()
            .filter(|(id, _)| !known.contains(id))
            .map(|(&id, sortable)| Student {
                id,
                name: sortable.split_once(", ").map_or_else(
                    || sortable.to_owned(),
                    |(last, first)| format!("{first} {last}"),
                ),
                sortable_name: sortable.to_owned(),
                alias: None,
            })
            .collect();
        pipeline.store.upsert_students(course_id, &students)?;
        Ok(())
    }

    async fn assignment(
        &mut self,
        course: Option<&tata_core::workspace::Course>,
        course_id: u64,
        id: u64,
        dir: &Path,
        aliases: &Aliases,
    ) -> Result<AssignmentReport> {
        let config: toml::Table = std::fs::read_to_string(dir.join("config.toml"))
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or_default();
        let name = str_at(&config, "assignment", "name")
            .map(str::to_owned)
            .or_else(|| aliases.name("assignment", id))
            .unwrap_or_else(|| format!("Assignment {id}"));
        let skip = |reason: &str| AssignmentReport {
            id,
            name: name.clone(),
            outcome: AssignmentOutcome::Skipped {
                reason: reason.to_owned(),
            },
        };
        let is_exam = config.contains_key("exam");
        let v2_dir = self
            .root
            .join("courses")
            .join(course_id.to_string())
            .join(id.to_string());
        if !numeric_dirs(&v2_dir.join("raw")).is_empty() {
            return Ok(skip("already has submissions in the workspace"));
        }
        let raw = raw_files(&dir.join("raw"));
        let grades = v1_grades(&dir.join("graded"));
        if raw.is_empty() && grades.is_empty() {
            return Ok(skip("no submissions"));
        }
        // An exam's answers become a quiz's; its key, the quiz's key.
        let exam = is_exam.then(|| exam::read(&name, &raw));
        if exam.as_ref().is_some_and(|e| e.students.is_empty()) {
            return Ok(skip("an exam whose answers could not be read"));
        }
        let key = match str_at(&config, "exam", "keys") {
            Some(rel) if is_exam => [self.v1.join(rel), dir.join(rel)]
                .into_iter()
                .find(|p| p.is_file())
                .map(|path| exam::key(&path))
                .transpose()
                .unwrap_or_else(|e| {
                    self.report
                        .notes
                        .push(format!("{name}: the exam key was not read: {e}"));
                    None
                }),
            _ => None,
        };
        let settings = self.settings(&config, dir)?;
        let files = raw.values().map(Vec::len).sum();
        let students = raw.len();
        let outcome = match (course, &self.workspace, self.dry_run) {
            (Some(course), Some(ws), false) => {
                let mut assignment = ws.add_assignment(course, id, &name)?;
                if let Some(exam) = &exam {
                    assignment = ws.set_source(
                        &assignment,
                        tata_core::workspace::Source::Quiz { quiz_id: None },
                    )?;
                    Self::write_assignment(&assignment, &settings, dir, &BTreeMap::new())?;
                    exam::save(&assignment, exam, key.as_ref())?;
                } else {
                    Self::write_assignment(&assignment, &settings, dir, &raw)?;
                }
                self.submissions(&assignment, &raw)?;
                let (kept, regrade) = self.adopt(&assignment, grades).await?;
                AssignmentOutcome::Migrated {
                    students,
                    files,
                    grades: kept,
                    regrade,
                    settings: settings.iter().map(Setting::describe).collect(),
                }
            }
            _ => AssignmentOutcome::Migrated {
                students,
                files,
                grades: grades.len(),
                regrade: Vec::new(),
                settings: settings.iter().map(Setting::describe).collect(),
            },
        };
        Ok(AssignmentReport { id, name, outcome })
    }

    /// v1 `[grading]`, `[processing]`, `[scoring]`, `[plagiarism]` as v2
    /// settings.
    fn settings(&mut self, config: &toml::Table, dir: &Path) -> Result<Vec<Setting>> {
        let mut out = Vec::new();
        let v1 = self.v1.clone();
        let resolve = |rel: &str| -> Option<PathBuf> {
            [v1.join(rel), dir.join(rel)]
                .into_iter()
                .find(|p| p.is_file())
        };
        if let Some(path) = str_at(config, "grading", "rubric").and_then(resolve) {
            let name = self.import(LibraryKind::Rubric, &path)?;
            out.push(Setting::text("grading", "rubric", name));
        }
        if let Some(list) = config.get("grading").and_then(|g| g.get("system_prompt")) {
            let paths: Vec<&str> = match list {
                toml::Value::String(s) => vec![s.as_str()],
                toml::Value::Array(a) => a.iter().filter_map(toml::Value::as_str).collect(),
                _ => Vec::new(),
            };
            let mut names = Vec::new();
            for path in paths.into_iter().filter_map(resolve) {
                names.push(self.import(LibraryKind::Prompt, &path)?);
            }
            if names != ["system"] {
                out.push(Setting::List("grading", "prompts", names));
            }
        }
        if let Some(provider) = str_at(config, "grading", "provider") {
            let name = self
                .imported
                .iter()
                .find(|(p, _)| {
                    p.parent() == Some(&self.v1.join("providers")) && library_name(p) == provider
                })
                .map_or_else(|| provider.to_owned(), |(_, n)| n.clone());
            out.push(Setting::text("grading", "provider", name));
        }
        if let Some(n) = config
            .get("grading")
            .and_then(|g| g.get("max_parallel_tasks"))
            .and_then(toml::Value::as_integer)
        {
            out.push(Setting::Int("grading", "max_parallel", n));
        }
        if let Some(b) = config
            .get("processing")
            .and_then(|g| g.get("visual_evaluation"))
            .and_then(toml::Value::as_bool)
        {
            out.push(Setting::Bool("processing", "visual_evaluation", b));
        }
        for (key, allowed) in [
            ("report_detail", &["full", "slim"][..]),
            ("output_style", &["markdown", "plain", "html"][..]),
        ] {
            if let Some(v) = str_at(config, "scoring", key).filter(|v| allowed.contains(v)) {
                out.push(Setting::text("scoring", key, v.to_owned()));
            }
        }
        if let Some(path) = str_at(config, "plagiarism", "template_file")
            .filter(|t| !t.is_empty())
            .and_then(resolve)
        {
            out.push(Setting::Template(path));
        }
        Ok(out)
    }

    fn write_assignment(
        assignment: &Assignment,
        settings: &[Setting],
        dir: &Path,
        raw: &BTreeMap<u64, Vec<(PathBuf, String)>>,
    ) -> Result<()> {
        let mut file = TomlFile::open(assignment.config_path())?;
        for setting in settings {
            match setting {
                Setting::Text(section, key, value) => file.set(section, key, value.as_str())?,
                Setting::List(section, key, values) => {
                    let mut array = Array::new();
                    for v in values {
                        array.push(v.as_str());
                    }
                    file.set(section, key, array)?;
                }
                Setting::Int(section, key, n) => file.set(section, key, *n)?,
                Setting::Bool(section, key, b) => file.set(section, key, *b)?,
                Setting::Template(path) => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    copy(path, &assignment.dir.join(name.as_ref()))?;
                    file.set("plagiarism", "template_file", name.as_ref())?;
                }
            }
        }
        file.save()?;

        let description = assignment.dir.join("description.html");
        if !description.exists()
            && let Ok(markdown) = std::fs::read_to_string(dir.join("assignment.md"))
        {
            let mut html = String::new();
            pulldown_cmark::html::push_html(&mut html, pulldown_cmark::Parser::new(&markdown));
            write(&description, html.as_bytes())?;
        }
        for (student, files) in raw {
            let into = assignment.raw_dir().join(student.to_string());
            for (src, name) in files {
                copy(src, &into.join(name))?;
            }
        }
        Ok(())
    }

    /// Converts the copied submissions and adopts the v1 grades.
    async fn adopt(
        &self,
        assignment: &Assignment,
        grades: BTreeMap<u64, std::result::Result<GradeResponse, String>>,
    ) -> Result<(usize, Vec<(u64, String)>)> {
        let Some(pipeline) = &self.pipeline else {
            return Ok((0, Vec::new()));
        };
        let sink: Sink = Arc::new(|_| {});
        let cancel = CancellationToken::new();
        pipeline
            .run_stages(&[Stage::Convert], assignment, &cancel, &sink)
            .await?;
        let mut regrade = Vec::new();
        let mut usable = Vec::new();
        for (student, grade) in grades {
            match grade {
                Ok(g) => usable.push((student, g)),
                Err(reason) => regrade.push((student, reason)),
            }
        }
        if usable.is_empty() {
            return Ok((0, regrade));
        }
        let adopted = match pipeline.adopt_grades(assignment, usable.iter().cloned()) {
            Ok(a) => a,
            // Not ready to grade (e.g. no rubric chosen): nothing to adopt
            // against.
            Err(e) => {
                let reason = e.to_string();
                regrade.extend(usable.iter().map(|(s, _)| (*s, reason.clone())));
                return Ok((0, regrade));
            }
        };
        regrade.extend(adopted.rejected);
        regrade.sort_by_key(|(s, _)| *s);
        if adopted.adopted > 0 {
            pipeline
                .run_stages(&[Stage::Score], assignment, &cancel, &sink)
                .await?;
        }
        Ok((adopted.adopted, regrade))
    }

    /// Submission records for students with files, so they are listed
    /// before the first fetch (which replaces these with Canvas's own).
    fn submissions(
        &self,
        assignment: &Assignment,
        raw: &BTreeMap<u64, Vec<(PathBuf, String)>>,
    ) -> Result<()> {
        let Some(pipeline) = &self.pipeline else {
            return Ok(());
        };
        let known: BTreeSet<u64> = pipeline
            .store
            .submissions(assignment.id)?
            .into_iter()
            .map(|s| s.student_id)
            .collect();
        let submissions: Vec<tata_core::store::Submission> = raw
            .iter()
            .filter(|(id, _)| !known.contains(id))
            .map(|(&student_id, files)| tata_core::store::Submission {
                student_id,
                // When v1 downloaded it; the next fetch puts Canvas's time
                // here.
                submitted_at: files
                    .iter()
                    .filter_map(|(src, _)| std::fs::metadata(src).ok()?.modified().ok())
                    .max()
                    .and_then(|t| jiff::Timestamp::try_from(t).ok())
                    .map(|t| t.to_string()),
                late: files
                    .iter()
                    .any(|(src, _)| src.to_string_lossy().contains("_LATE_")),
                missing: false,
                workflow_state: "submitted".to_owned(),
                attempt: None,
                late_policy_status: None,
                excused: false,
                seconds_late: 0,
                points_deducted: 0.0,
            })
            .collect();
        pipeline
            .store
            .upsert_submissions(assignment.id, &submissions)?;
        Ok(())
    }

    fn notes(&mut self) {
        let notes = &mut self.report.notes;
        if self.v1.join("exams").is_dir() {
            notes.push(
                "exams/ was not copied: each exam became a quiz, with its answer key in the \
                 quiz's quiz/key.toml. Anything else there stays in the v1 folder."
                    .to_owned(),
            );
        }
        if self.v1.join("hooks").is_dir() {
            notes.push(
                "hooks/ was not migrated: v1 hooks are Python scripts with a different \
                 interface. Add hooks again under the workspace's hooks/ if you still need them."
                    .to_owned(),
            );
        }
        notes.push(
            "v1 reports, logs, and similarity results are not copied: Score and Similarity \
             recompute them."
                .to_owned(),
        );
        if self.report.library.iter().any(|i| !i.problems.is_empty()) {
            notes.push(
                "Some library items have problems; fix them in the app's Library.".to_owned(),
            );
        }
    }
}

/// One grading setting carried over.
enum Setting {
    Text(&'static str, &'static str, String),
    List(&'static str, &'static str, Vec<String>),
    Int(&'static str, &'static str, i64),
    Bool(&'static str, &'static str, bool),
    /// The plagiarism starter-code file (copied into the assignment).
    Template(PathBuf),
}

impl Setting {
    const fn text(section: &'static str, key: &'static str, value: String) -> Self {
        Self::Text(section, key, value)
    }

    fn describe(&self) -> String {
        match self {
            Self::Text(_, key, v) => format!("{key} = {v}"),
            Self::List(_, key, v) => format!("{key} = {}", v.join(", ")),
            Self::Int(_, key, n) => format!("{key} = {n}"),
            Self::Bool(_, key, b) => format!("{key} = {b}"),
            Self::Template(path) => format!(
                "template_file = {}",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
        }
    }
}

/// `[course]`, `[assignment]`, and `[student]` display names from v1's
/// `alias.toml` files (closer files win).
#[derive(Clone, Debug, Default)]
struct Aliases(BTreeMap<String, BTreeMap<u64, String>>);

impl Aliases {
    fn read(path: &Path) -> Self {
        let table: toml::Table = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.parse().ok())
            .unwrap_or_default();
        let mut out = BTreeMap::new();
        for (section, entries) in table {
            let Some(entries) = entries.as_table() else {
                continue;
            };
            let names = entries
                .iter()
                .filter_map(|(id, name)| Some((id.parse().ok()?, name.as_str()?.trim().to_owned())))
                .filter(|(_, name): &(u64, String)| !name.is_empty())
                .collect();
            out.insert(section, names);
        }
        Self(out)
    }

    /// These aliases overridden by `closer`.
    fn under(&self, closer: &Self) -> Self {
        let mut out = self.0.clone();
        for (section, names) in &closer.0 {
            out.entry(section.clone())
                .or_default()
                .extend(names.iter().map(|(k, v)| (*k, v.clone())));
        }
        Self(out)
    }

    fn name(&self, section: &str, id: u64) -> Option<String> {
        self.0.get(section)?.get(&id).cloned()
    }

    fn table(&self, section: &str) -> impl Iterator<Item = (u64, &str)> {
        self.0
            .get(section)
            .into_iter()
            .flatten()
            .map(|(id, name)| (*id, name.as_str()))
    }
}

/// The Canvas user id a v1 file or folder name belongs to:
/// `<uid>`, `<uid>.<ext>`, `<uid>_<n>.<ext>`, or `<uid>_LATE_<n>.<ext>`.
fn student_of(name: &str) -> Option<u64> {
    let digits = name
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(name.len());
    let rest = &name[digits..];
    if digits == 0 || !(rest.is_empty() || rest.starts_with('.') || rest.starts_with('_')) {
        return None;
    }
    name[..digits].parse().ok()
}

/// v1 keeps one file per student as `raw/<uid>[_<n>|_LATE_<n>].<ext>` and
/// several in `raw/<uid>/`; v2 keeps every student's files in `raw/<uid>/`,
/// with a text-entry body named `submission.html`. Returns, per student, the
/// files to copy and their v2 names.
fn raw_files(raw: &Path) -> BTreeMap<u64, Vec<(PathBuf, String)>> {
    let mut out: BTreeMap<u64, Vec<(PathBuf, String)>> = BTreeMap::new();
    let v2_name = |student: u64, name: &str| {
        if name == format!("{student}.html") {
            "submission.html".to_owned()
        } else {
            name.to_owned()
        }
    };
    for entry in sorted_entries(raw) {
        let name = entry
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let Some(student) = student_of(&name) else {
            continue;
        };
        let files = out.entry(student).or_default();
        if entry.is_dir() {
            for file in sorted_entries(&entry).into_iter().filter(|p| p.is_file()) {
                let name = file
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                files.push((file, v2_name(student, &name)));
            }
        } else {
            files.push((entry, v2_name(student, &name)));
        }
    }
    out.retain(|_, files| !files.is_empty());
    out
}

/// v1 `graded/<uid>[…].json` files per student. A student with several
/// (e.g. a late resubmission graded separately) or an unreadable file gets an
/// error, so they are graded again.
fn v1_grades(dir: &Path) -> BTreeMap<u64, std::result::Result<GradeResponse, String>> {
    let mut found: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    for path in files_with_ext(dir, "json") {
        if let Some(student) = path
            .file_stem()
            .and_then(|s| student_of(&s.to_string_lossy()))
        {
            found.entry(student).or_default().push(path);
        }
    }
    found
        .into_iter()
        .map(|(student, paths)| {
            let grade = match &paths[..] {
                [one] => read_grade(one),
                many => Err(format!(
                    "{} v1 grades ({})",
                    many.len(),
                    many.iter()
                        .filter_map(|p| p.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            };
            (student, grade)
        })
        .collect()
}

/// A v1 graded file: `{criterion_slug: {rating, feedback, chain_of_thought}}`.
fn read_grade(path: &Path) -> std::result::Result<GradeResponse, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&text).map_err(|e| format!("unreadable v1 grade: {e}"))?;
    let grade: GradeResponse = value
        .into_iter()
        .filter(|(_, v)| v.get("rating").is_some_and(serde_json::Value::is_string))
        .filter_map(|(k, v)| Some((k, serde_json::from_value::<CriterionGrade>(v).ok()?)))
        .collect();
    if grade.is_empty() {
        Err("empty v1 grade".to_owned())
    } else {
        Ok(grade)
    }
}

fn problems(kind: LibraryKind, name: &str, text: &str) -> Vec<String> {
    match kind {
        LibraryKind::Rubric => match text.parse::<tata_core::rubric::Rubric>() {
            Ok(_) => Vec::new(),
            Err(e) => vec![e.to_string()],
        },
        LibraryKind::Prompt => Vec::new(),
        LibraryKind::Provider => match toml::from_str::<tata_core::provider::Provider>(text) {
            Ok(mut p) => {
                name.clone_into(&mut p.name);
                p.problems()
            }
            Err(e) => vec![e.message().to_owned()],
        },
    }
}

/// A file's stem as a library name (letters, digits, space, `-`, `_`, `.`).
fn library_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_ .".contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_start_matches('.').replace("..", ".");
    if name.trim().is_empty() {
        "imported".to_owned()
    } else {
        name
    }
}

fn str_at<'a>(table: &'a toml::Table, section: &str, key: &str) -> Option<&'a str> {
    table.get(section)?.get(key)?.as_str()
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn numeric_dirs(dir: &Path) -> Vec<(u64, PathBuf)> {
    sorted_entries(dir)
        .into_iter()
        .filter(|p| p.is_dir())
        .filter_map(|p| Some((p.file_name()?.to_str()?.parse().ok()?, p)))
        .collect()
}

fn files_with_ext(dir: &Path, ext: &str) -> Vec<PathBuf> {
    sorted_entries(dir)
        .into_iter()
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == ext))
        .collect()
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    std::fs::write(path, bytes).map_err(io_err(path))
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(io_err(parent))?;
    }
    std::fs::copy(from, to).map(|_| ()).map_err(io_err(to))
}

mod exam;
#[cfg(test)]
mod tests;
