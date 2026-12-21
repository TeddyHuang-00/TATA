//! The on-disk workspace: where courses, assignments, and the shared library
//! live.
//!
//! ```text
//! <root>/
//!   tata.toml                          workspace defaults (+ [canvas])
//!   library/rubrics/<name>.toml
//!   library/prompts/<name>.md
//!   library/providers/<name>.toml
//!   courses/<course id>/course.toml    [course] id, name (+ settings)
//!   courses/<course id>/<assignment id>/
//!     assignment.toml                  [assignment] id, name (+ settings)
//!     raw/  processed/  screenshots/
//!   .tata/                             machine state (database, caches)
//! ```
//!
//! People edit the TOML files (directly or through the app); everything the
//! pipeline produces lives under `.tata/` or the per-assignment folders.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    provider::{Provider, ProviderError},
    rubric::{Rubric, RubricError},
    settings::{self, Settings},
};

const WORKSPACE_FILE: &str = "tata.toml";
const COURSE_FILE: &str = "course.toml";
const ASSIGNMENT_FILE: &str = "assignment.toml";

/// Files a new workspace starts with: `(path relative to root, contents)`.
const SEED: &[(&str, &str)] = &[
    (WORKSPACE_FILE, include_str!("../assets/tata.toml")),
    (
        "library/prompts/system.md",
        include_str!("../assets/prompts/system.md"),
    ),
    (
        "library/prompts/lab.md",
        include_str!("../assets/prompts/lab.md"),
    ),
    (
        "library/prompts/exam.md",
        include_str!("../assets/prompts/exam.md"),
    ),
    (
        "library/prompts/discussion.md",
        include_str!("../assets/prompts/discussion.md"),
    ),
    (
        "library/rubrics/example.toml",
        include_str!("../assets/rubrics/example.toml"),
    ),
    (
        "library/rubrics/discussion.toml",
        include_str!("../assets/rubrics/discussion.toml"),
    ),
    (
        "library/providers/ollama.toml",
        include_str!("../assets/providers/ollama.toml"),
    ),
];

/// Kinds of reusable library items.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LibraryKind {
    Rubric,
    Prompt,
    Provider,
}

impl LibraryKind {
    const fn dir(self) -> &'static str {
        match self {
            Self::Rubric => "library/rubrics",
            Self::Prompt => "library/prompts",
            Self::Provider => "library/providers",
        }
    }

    const fn extension(self) -> &'static str {
        match self {
            Self::Rubric | Self::Provider => "toml",
            Self::Prompt => "md",
        }
    }
}

/// Canvas connection details. The token itself is kept in the OS keyring by
/// the app, never in this file.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CanvasConfig {
    /// e.g. `https://your-school.instructure.com`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct CourseHeader {
    id: u64,
    name: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct AssignmentHeader {
    id: u64,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<SourceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    topic_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quiz_id: Option<u64>,
    /// An ungraded discussion topic with no Canvas assignment: `id` is the
    /// topic's, and nothing is published.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    standalone: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum SourceKind {
    Assignment,
    Discussion,
    Quiz,
}

impl AssignmentHeader {
    fn new(id: u64, name: &str, source: Source) -> Self {
        let (kind, topic_id, quiz_id) = match source {
            Source::Submission => (None, None, None),
            Source::Discussion { topic_id } => (Some(SourceKind::Discussion), Some(topic_id), None),
            Source::Quiz { quiz_id } => (Some(SourceKind::Quiz), None, quiz_id),
        };
        Self {
            id,
            name: name.to_owned(),
            kind,
            topic_id,
            quiz_id,
            standalone: false,
        }
    }

    fn source(&self, path: &Path) -> Result<Source, WorkspaceError> {
        match (self.kind, self.topic_id) {
            (None | Some(SourceKind::Assignment), _) => Ok(Source::Submission),
            (Some(SourceKind::Discussion), Some(topic_id)) => Ok(Source::Discussion { topic_id }),
            (Some(SourceKind::Discussion), None) => Err(WorkspaceError::Toml {
                path: path.to_owned(),
                message: "[assignment]: a discussion needs topic_id".to_owned(),
            }),
            (Some(SourceKind::Quiz), _) => Ok(Source::Quiz {
                quiz_id: self.quiz_id,
            }),
        }
    }
}

/// Where an assignment's work comes from on Canvas. Written into
/// `[assignment]` as `kind = "discussion"` with `topic_id`, or
/// `kind = "quiz"` with `quiz_id`; a plain assignment writes nothing.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Files, text, or a URL handed in on the assignment.
    #[default]
    Submission,
    /// Posts in a discussion topic. The topic may belong to the assignment
    /// (a graded discussion) or be linked to it by hand (an assignment that
    /// collects nothing itself).
    Discussion { topic_id: u64 },
    /// A quiz: a classic quiz when `quiz_id` is set, otherwise New Quizzes
    /// (answers come from an exported report).
    Quiz {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quiz_id: Option<u64>,
    },
}

impl Source {
    /// One word for the kind, as the front ends show it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Submission => "assignment",
            Self::Discussion { .. } => "discussion",
            Self::Quiz { .. } => "quiz",
        }
    }
}

/// A course folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Course {
    /// Canvas course id.
    pub id: u64,
    pub name: String,
    pub dir: PathBuf,
}

/// An assignment folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Assignment {
    /// Canvas assignment id.
    pub id: u64,
    pub course_id: u64,
    pub name: String,
    pub dir: PathBuf,
    /// Where students' work comes from.
    pub source: Source,
    /// An ungraded discussion topic with no Canvas assignment (`id` is the
    /// topic's): read and graded here, never published.
    pub standalone: bool,
}

impl Course {
    /// The course's settings file (`course.toml`).
    pub fn config_path(&self) -> PathBuf {
        self.dir.join(COURSE_FILE)
    }
}

impl Assignment {
    /// Downloaded submissions, one file or folder per student.
    pub fn raw_dir(&self) -> PathBuf {
        self.dir.join("raw")
    }

    /// Markdown produced from each submission.
    pub fn processed_dir(&self) -> PathBuf {
        self.dir.join("processed")
    }

    /// Rendered pages and figures for visual evaluation.
    pub fn screenshots_dir(&self) -> PathBuf {
        self.dir.join("screenshots")
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join(ASSIGNMENT_FILE)
    }
}

/// An opened workspace.
#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// Opens an existing workspace (a folder with `tata.toml`).
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, WorkspaceError> {
        let root = root.into();
        if !root.join(WORKSPACE_FILE).is_file() {
            return Err(WorkspaceError::NotAWorkspace(root));
        }
        Ok(Self { root })
    }

    /// Creates a workspace with the bundled prompts, example rubric, and a
    /// local Ollama provider. Existing files are never overwritten, so this is
    /// also safe on a folder that is already a workspace.
    pub fn init(root: impl Into<PathBuf>) -> Result<Self, WorkspaceError> {
        let root = root.into();
        // Starter files go into new workspaces only: in an existing one they
        // could bring back items the user deleted. Nothing is overwritten.
        if !root.join(WORKSPACE_FILE).exists() {
            for (rel, contents) in SEED {
                let path = root.join(rel);
                if !path.exists() {
                    write_new(&path, contents)?;
                }
            }
        }
        fs::create_dir_all(root.join("courses")).map_err(io_at(&root))?;
        fs::create_dir_all(root.join(".tata")).map_err(io_at(&root))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Folder for machine-managed state (database, caches, logs).
    pub fn state_dir(&self) -> PathBuf {
        self.root.join(".tata")
    }

    /// Canvas settings from `tata.toml`.
    pub fn canvas(&self) -> Result<CanvasConfig, WorkspaceError> {
        let table = read_table(&self.root.join(WORKSPACE_FILE))?;
        table.get("canvas").map_or_else(
            || Ok(CanvasConfig::default()),
            |value| {
                value
                    .clone()
                    .try_into()
                    .map_err(|e: toml::de::Error| WorkspaceError::Toml {
                        path: self.root.join(WORKSPACE_FILE),
                        message: e.message().to_owned(),
                    })
            },
        )
    }

    // ----- courses and assignments -----

    /// All courses, sorted by name.
    pub fn courses(&self) -> Result<Vec<Course>, WorkspaceError> {
        let mut courses = Vec::new();
        for dir in subdirs(&self.root.join("courses"))? {
            let file = dir.join(COURSE_FILE);
            if !file.is_file() {
                continue;
            }
            let header: CourseHeader = read_header(&file, "course")?;
            courses.push(Course {
                id: header.id,
                name: header.name,
                dir,
            });
        }
        courses.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(courses)
    }

    pub fn course(&self, id: u64) -> Result<Course, WorkspaceError> {
        self.courses()?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or(WorkspaceError::UnknownCourse(id))
    }

    /// Adds a course folder, or returns the existing one with that id.
    pub fn add_course(&self, id: u64, name: &str) -> Result<Course, WorkspaceError> {
        if let Ok(existing) = self.course(id) {
            return Ok(existing);
        }
        let dir = self.root.join("courses").join(id.to_string());
        let removed = self.removed_dir(id).join(COURSE_FILE);
        if removed.is_file() && !dir.join(COURSE_FILE).exists() {
            move_path(&removed, &dir.join(COURSE_FILE))?;
            return self.course(id);
        }
        let header = CourseHeader {
            id,
            name: name.to_owned(),
        };
        write_new(&dir.join(COURSE_FILE), &header_toml("course", &header))?;
        Ok(Course {
            id,
            name: name.to_owned(),
            dir,
        })
    }

    /// Assignments of a course, sorted by name.
    #[expect(clippy::unused_self, reason = "a workspace query, like the others")]
    pub fn assignments(&self, course: &Course) -> Result<Vec<Assignment>, WorkspaceError> {
        let mut out = Vec::new();
        for dir in subdirs(&course.dir)? {
            let file = dir.join(ASSIGNMENT_FILE);
            if !file.is_file() {
                continue;
            }
            let header: AssignmentHeader = read_header(&file, "assignment")?;
            out.push(Assignment {
                id: header.id,
                course_id: course.id,
                source: header.source(&file)?,
                standalone: header.standalone,
                name: header.name,
                dir,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    /// Adds an assignment folder, or returns the existing one with that id.
    pub fn add_assignment(
        &self,
        course: &Course,
        id: u64,
        name: &str,
    ) -> Result<Assignment, WorkspaceError> {
        self.add_assignment_from(course, id, name, Source::Submission)
    }

    /// Adds an assignment folder whose work comes from `source`, or returns
    /// the existing one with that id (its source unchanged; see
    /// [`Self::set_source`]).
    pub fn add_assignment_from(
        &self,
        course: &Course,
        id: u64,
        name: &str,
        source: Source,
    ) -> Result<Assignment, WorkspaceError> {
        if let Some(existing) = self.assignments(course)?.into_iter().find(|a| a.id == id) {
            return Ok(existing);
        }
        let dir = course.dir.join(id.to_string());
        let removed = self.removed_dir(course.id).join(id.to_string());
        if removed.join(ASSIGNMENT_FILE).is_file() && !dir.exists() {
            move_path(&removed, &dir)?;
            let file = dir.join(ASSIGNMENT_FILE);
            let header: AssignmentHeader = read_header(&file, "assignment")?;
            return Ok(Assignment {
                id,
                course_id: course.id,
                source: header.source(&file)?,
                standalone: header.standalone,
                name: header.name,
                dir,
            });
        }
        let header = AssignmentHeader::new(id, name, source);
        write_new(
            &dir.join(ASSIGNMENT_FILE),
            &header_toml("assignment", &header),
        )?;
        Ok(Assignment {
            id,
            course_id: course.id,
            name: name.to_owned(),
            dir,
            source,
            standalone: false,
        })
    }

    /// Adds an ungraded discussion topic that has no Canvas assignment, under
    /// the topic's id, or returns it when already added. Refuses when an
    /// assignment of the course already has that id.
    pub fn add_standalone_topic(
        &self,
        course: &Course,
        topic_id: u64,
        name: &str,
    ) -> Result<Assignment, WorkspaceError> {
        if let Some(existing) = self
            .assignments(course)?
            .into_iter()
            .find(|a| a.id == topic_id)
        {
            return if existing.standalone {
                Ok(existing)
            } else {
                Err(WorkspaceError::Toml {
                    path: existing.config_path(),
                    message: format!(
                        "assignment {topic_id} already uses this id; link the topic to an \
                         assignment instead"
                    ),
                })
            };
        }
        let dir = course.dir.join(topic_id.to_string());
        let source = Source::Discussion { topic_id };
        let header = AssignmentHeader {
            standalone: true,
            ..AssignmentHeader::new(topic_id, name, source)
        };
        write_new(
            &dir.join(ASSIGNMENT_FILE),
            &header_toml("assignment", &header),
        )?;
        Ok(Assignment {
            id: topic_id,
            course_id: course.id,
            name: name.to_owned(),
            dir,
            source,
            standalone: true,
        })
    }

    /// Changes where an assignment's work comes from, keeping everything
    /// else in its `assignment.toml` (comments included).
    #[expect(clippy::unused_self, reason = "a workspace edit, like the others")]
    pub fn set_source(
        &self,
        assignment: &Assignment,
        source: Source,
    ) -> Result<Assignment, WorkspaceError> {
        let path = assignment.config_path();
        let text = fs::read_to_string(&path).map_err(io_at(&path))?;
        let mut doc: toml_edit::DocumentMut =
            text.parse()
                .map_err(|e: toml_edit::TomlError| WorkspaceError::Toml {
                    path: path.clone(),
                    message: e.message().to_owned(),
                })?;
        let section = doc["assignment"]
            .as_table_mut()
            .ok_or_else(|| WorkspaceError::Toml {
                path: path.clone(),
                message: "missing [assignment] section".to_owned(),
            })?;
        for key in ["kind", "topic_id", "quiz_id"] {
            section.remove(key);
        }
        #[expect(clippy::cast_possible_wrap, reason = "Canvas ids fit in i64")]
        match source {
            Source::Submission => {}
            Source::Discussion { topic_id } => {
                section["kind"] = toml_edit::value("discussion");
                section["topic_id"] = toml_edit::value(topic_id as i64);
            }
            Source::Quiz { quiz_id } => {
                section["kind"] = toml_edit::value("quiz");
                if let Some(id) = quiz_id {
                    section["quiz_id"] = toml_edit::value(id as i64);
                }
            }
        }
        write_new(&path, &doc.to_string())?;
        Ok(Assignment {
            source,
            ..assignment.clone()
        })
    }

    /// Where removed courses and assignments wait, as `<course>/<assignment>`.
    fn removed_dir(&self, course_id: u64) -> PathBuf {
        self.state_dir().join("removed").join(course_id.to_string())
    }

    /// Takes an assignment out of the workspace: its folder moves to
    /// `.tata/removed`, and adding it again brings it back. Returns where
    /// it went.
    pub fn remove_assignment(&self, assignment: &Assignment) -> Result<PathBuf, WorkspaceError> {
        let dest = free_path(
            &self
                .removed_dir(assignment.course_id)
                .join(assignment.id.to_string()),
        );
        move_path(&assignment.dir, &dest)?;
        Ok(dest)
    }

    /// Takes a course and its assignments out of the workspace, as
    /// [`Self::remove_assignment`] does.
    pub fn remove_course(&self, course: &Course) -> Result<PathBuf, WorkspaceError> {
        for assignment in self.assignments(course)? {
            self.remove_assignment(&assignment)?;
        }
        let dest = self.removed_dir(course.id);
        // The course file goes last: until then the course is still listed,
        // so a move that failed half way can be repeated.
        let mut rest = Vec::new();
        for entry in fs::read_dir(&course.dir).map_err(io_at(&course.dir))? {
            rest.push(entry.map_err(io_at(&course.dir))?.file_name());
        }
        rest.sort_by_key(|name| name == COURSE_FILE);
        for name in rest {
            move_path(&course.dir.join(&name), &free_path(&dest.join(&name)))?;
        }
        fs::remove_dir(&course.dir).map_err(io_at(&course.dir))?;
        Ok(dest)
    }

    /// Effective settings for an assignment (workspace < course < assignment).
    pub fn settings(&self, assignment: &Assignment) -> Result<Settings, WorkspaceError> {
        let course_file = assignment
            .dir
            .parent()
            .map_or_else(PathBuf::new, |p| p.join(COURSE_FILE));
        Self::resolve(&[
            self.root.join(WORKSPACE_FILE),
            course_file,
            assignment.config_path(),
        ])
    }

    /// Workspace defaults (built-in defaults < `tata.toml`).
    pub fn default_settings(&self) -> Result<Settings, WorkspaceError> {
        Self::resolve(&[self.root.join(WORKSPACE_FILE)])
    }

    /// A course's settings (workspace defaults < `course.toml`).
    pub fn course_settings(&self, course: &Course) -> Result<Settings, WorkspaceError> {
        Self::resolve(&[self.root.join(WORKSPACE_FILE), course.config_path()])
    }

    /// The settings file of the workspace itself (`tata.toml`).
    pub fn config_path(&self) -> PathBuf {
        self.root.join(WORKSPACE_FILE)
    }

    fn resolve(paths: &[PathBuf]) -> Result<Settings, WorkspaceError> {
        let mut layers = Vec::with_capacity(paths.len());
        for path in paths {
            if path.is_file() {
                layers.push(read_table(path)?);
            }
        }
        settings::resolve(&layers).map_err(|e| WorkspaceError::Toml {
            path: paths.last().cloned().unwrap_or_default(),
            message: e.message().to_owned(),
        })
    }

    // ----- library -----

    /// Names (file stems) of library items of `kind`, sorted.
    pub fn library_names(&self, kind: LibraryKind) -> Result<Vec<String>, WorkspaceError> {
        let dir = self.root.join(kind.dir());
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io_at(&dir)(e)),
        };
        let mut names = Vec::new();
        for entry in entries {
            let path = entry.map_err(io_at(&dir))?.path();
            if path.extension().and_then(|e| e.to_str()) == Some(kind.extension())
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                names.push(stem.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Path of a library item (it may not exist yet).
    pub fn library_path(&self, kind: LibraryKind, name: &str) -> PathBuf {
        self.root
            .join(kind.dir())
            .join(format!("{name}.{}", kind.extension()))
    }

    pub fn rubric(&self, name: &str) -> Result<Rubric, WorkspaceError> {
        Ok(Rubric::load(&self.library_path(LibraryKind::Rubric, name))?)
    }

    /// The bundled prompt that suits work from `source`, written into the
    /// library when it is not there. `None` for plain assignments.
    pub fn prompt_for(&self, source: Source) -> Result<Option<&'static str>, WorkspaceError> {
        let name = match source {
            Source::Submission => return Ok(None),
            Source::Discussion { .. } => "discussion",
            Source::Quiz { .. } => "exam",
        };
        let path = self.library_path(LibraryKind::Prompt, name);
        if !path.exists()
            && let Some((_, contents)) = SEED
                .iter()
                .find(|(rel, _)| *rel == format!("library/prompts/{name}.md"))
        {
            write_new(&path, contents)?;
        }
        Ok(Some(name))
    }

    pub fn prompt(&self, name: &str) -> Result<String, WorkspaceError> {
        let path = self.library_path(LibraryKind::Prompt, name);
        fs::read_to_string(&path).map_err(io_at(&path))
    }

    pub fn provider(&self, name: &str) -> Result<Provider, WorkspaceError> {
        Ok(Provider::load(
            &self.library_path(LibraryKind::Provider, name),
        )?)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    #[error("{0} is not a TATA workspace (no tata.toml)")]
    NotAWorkspace(PathBuf),
    #[error("no course with id {0} in this workspace")]
    UnknownCourse(u64),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path}: {message}")]
    Toml { path: PathBuf, message: String },
    #[error(transparent)]
    Rubric(#[from] RubricError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

fn io_at(path: &Path) -> impl Fn(io::Error) -> WorkspaceError + '_ {
    move |source| WorkspaceError::Io {
        path: path.to_owned(),
        source,
    }
}

fn read_table(path: &Path) -> Result<toml::Table, WorkspaceError> {
    let text = fs::read_to_string(path).map_err(io_at(path))?;
    text.parse()
        .map_err(|e: toml::de::Error| WorkspaceError::Toml {
            path: path.to_owned(),
            message: e.message().to_owned(),
        })
}

fn read_header<T: serde::de::DeserializeOwned>(
    path: &Path,
    section: &str,
) -> Result<T, WorkspaceError> {
    let table = read_table(path)?;
    let value = table
        .get(section)
        .cloned()
        .ok_or_else(|| WorkspaceError::Toml {
            path: path.to_owned(),
            message: format!("missing [{section}] section"),
        })?;
    value
        .try_into()
        .map_err(|e: toml::de::Error| WorkspaceError::Toml {
            path: path.to_owned(),
            message: format!("[{section}]: {}", e.message()),
        })
}

#[expect(clippy::expect_used, reason = "headers are plain id/name tables")]
fn header_toml<T: Serialize>(section: &str, header: &T) -> String {
    let mut table = toml::Table::new();
    table.insert(
        section.to_owned(),
        toml::Value::try_from(header).expect("header serializes"),
    );
    toml::to_string(&table).expect("header table serializes")
}

/// Writes a new file atomically (temp file + rename), creating parent folders.
fn write_new(path: &Path, contents: &str) -> Result<(), WorkspaceError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(io_at(parent))?;
    let tmp = path.with_extension("tmp~");
    fs::write(&tmp, contents).map_err(io_at(&tmp))?;
    fs::rename(&tmp, path).map_err(io_at(path))
}

/// Moves a file or folder within the workspace, creating parent folders.
fn move_path(from: &Path, to: &Path) -> Result<(), WorkspaceError> {
    let parent = to.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(io_at(parent))?;
    fs::rename(from, to).map_err(io_at(from))
}

/// `path`, or with a number added when something is already there.
fn free_path(path: &Path) -> PathBuf {
    let mut free = path.to_owned();
    let mut n = 2;
    while free.exists() {
        let mut name = path.file_name().unwrap_or_default().to_owned();
        name.push(format!("-{n}"));
        free = path.with_file_name(name);
        n += 1;
    }
    free
}

fn subdirs(dir: &Path) -> Result<Vec<PathBuf>, WorkspaceError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_at(dir)(e)),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(io_at(dir))?;
        if entry.file_type().map_err(io_at(dir))?.is_dir() {
            out.push(entry.path());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn init_seeds_a_usable_library() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        assert_eq!(
            ws.library_names(LibraryKind::Prompt).unwrap(),
            ["discussion", "exam", "lab", "system"]
        );
        assert_eq!(ws.rubric("example").unwrap().criteria.len(), 2);
        let ollama = ws.provider("ollama").unwrap();
        assert!(ollama.is_local());
        assert!(ws.prompt("system").unwrap().contains("Feedback Principles"));
        assert!(Workspace::open(tmp.path()).is_ok());
    }

    #[test]
    fn an_assignment_remembers_where_its_work_comes_from() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let course = ws.add_course(12345, "CS 1010").unwrap();
        let lab = ws.add_assignment(&course, 1, "Lab").unwrap();
        assert_eq!(lab.source, Source::Submission);
        let text = fs::read_to_string(lab.config_path()).unwrap();
        assert!(!text.contains("kind"), "a plain assignment writes no kind");

        let forum = Source::Discussion { topic_id: 77 };
        ws.add_assignment_from(&course, 2, "Forum", forum).unwrap();
        let quiz = Source::Quiz { quiz_id: Some(9) };
        ws.add_assignment_from(&course, 3, "Quiz", quiz).unwrap();
        let sources: Vec<_> = ws
            .assignments(&course)
            .unwrap()
            .into_iter()
            .map(|a| a.source)
            .collect();
        assert_eq!(sources, [forum, Source::Submission, quiz]);

        // Linking a topic later keeps the rest of the file.
        let path = lab.config_path();
        let edited = format!("# my notes\n{}\n[grading]\nrubric = \"lab\"\n", text.trim());
        fs::write(&path, edited).unwrap();
        let linked = ws
            .set_source(&lab, Source::Discussion { topic_id: 5 })
            .unwrap();
        assert_eq!(linked.source, Source::Discussion { topic_id: 5 });
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("# my notes") && text.contains("rubric = \"lab\""));
        assert_eq!(ws.assignments(&course).unwrap()[1].source, linked.source);
        ws.set_source(&linked, Source::Submission).unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("topic_id"));
    }

    #[test]
    fn a_discussion_without_a_topic_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let course = ws.add_course(12345, "CS 1010").unwrap();
        let dir = course.dir.join("4");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(ASSIGNMENT_FILE),
            "[assignment]\nid = 4\nname = \"X\"\nkind = \"discussion\"\n",
        )
        .unwrap();
        let err = ws.assignments(&course).unwrap_err().to_string();
        assert!(err.contains("topic_id"), "{err}");
    }

    #[test]
    fn init_keeps_existing_workspaces_as_they_are() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let prompt = ws.library_path(LibraryKind::Prompt, "system");
        fs::write(&prompt, "mine").unwrap();
        let example = ws.library_path(LibraryKind::Rubric, "example");
        fs::remove_file(&example).unwrap();
        fs::write(tmp.path().join(".tata/state.db"), "data").unwrap();
        fs::write(tmp.path().join("tata.toml"), "[canvas]\nbase_url = 'x'\n").unwrap();

        // What the app does on every launch, including after an update.
        Workspace::init(tmp.path()).unwrap();
        assert_eq!(fs::read_to_string(prompt).unwrap(), "mine");
        assert!(!example.exists(), "deleted starter items stay deleted");
        assert_eq!(
            fs::read_to_string(tmp.path().join(".tata/state.db")).unwrap(),
            "data"
        );
        assert!(
            fs::read_to_string(tmp.path().join("tata.toml"))
                .unwrap()
                .contains("base_url")
        );
    }

    #[test]
    fn open_rejects_plain_folders() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            Workspace::open(tmp.path()),
            Err(WorkspaceError::NotAWorkspace(_))
        ));
    }

    #[test]
    fn courses_and_assignments_round_trip_and_layer_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let course = ws.add_course(12_345, "CS 1010 — Intro to AI").unwrap();
        // Adding twice returns the same course.
        assert_eq!(ws.add_course(12_345, "ignored").unwrap(), course);
        let lab = ws.add_assignment(&course, 42, "Lab 1").unwrap();
        ws.add_assignment(&course, 7, "Exam").unwrap();

        assert_eq!(ws.courses().unwrap(), vec![course.clone()]);
        let names: Vec<_> = ws
            .assignments(&course)
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, ["Exam", "Lab 1"]);

        // Workspace says ollama; course overrides; assignment adds the rubric.
        fs::write(
            course.dir.join(COURSE_FILE),
            "[course]\nid = 12345\nname = 'CS 1010'\n[grading]\nmax_parallel = 3\n",
        )
        .unwrap();
        fs::write(
            lab.config_path(),
            "[assignment]\nid = 42\nname = 'Lab 1'\n[grading]\nrubric = 'example'\n",
        )
        .unwrap();
        let s = ws.settings(&lab).unwrap();
        assert_eq!(s.grading.provider.as_deref(), Some("ollama"));
        assert_eq!(s.grading.max_parallel, 3);
        assert_eq!(s.grading.rubric.as_deref(), Some("example"));
        assert_eq!(s.missing_for_grading(), Vec::<&str>::new());
        assert_eq!(lab.raw_dir(), lab.dir.join("raw"));
    }

    #[test]
    fn removed_items_come_back_when_added_again() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let course = ws.add_course(1, "Course").unwrap();
        let lab = ws.add_assignment(&course, 2, "Lab").unwrap();
        ws.add_assignment(&course, 3, "Exam").unwrap();
        fs::write(lab.dir.join("notes.md"), "mine").unwrap();

        let dest = ws.remove_assignment(&lab).unwrap();
        assert!(dest.starts_with(tmp.path().join(".tata/removed")));
        assert_eq!(ws.assignments(&course).unwrap().len(), 1);
        let again = ws.add_assignment(&course, 2, "ignored").unwrap();
        assert_eq!(again, lab);
        assert_eq!(
            fs::read_to_string(lab.dir.join("notes.md")).unwrap(),
            "mine"
        );

        fs::write(course.dir.join("extra.txt"), "x").unwrap();
        ws.remove_course(&course).unwrap();
        assert_eq!(ws.courses().unwrap(), vec![]);
        assert_eq!(ws.add_course(1, "ignored").unwrap(), course);
        assert_eq!(ws.assignments(&course).unwrap(), vec![], "one at a time");
        assert_eq!(ws.add_assignment(&course, 2, "ignored").unwrap(), lab);
        // Removed twice: nothing is overwritten.
        fs::create_dir_all(tmp.path().join(".tata/removed/1/2")).unwrap();
        assert!(ws.remove_assignment(&lab).unwrap().ends_with("2-2"));
    }

    #[test]
    fn broken_files_name_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        let course = ws.add_course(1, "C").unwrap();
        fs::write(course.dir.join(COURSE_FILE), "[course]\nid = 'x'\n").unwrap();
        let err = ws.courses().unwrap_err().to_string();
        assert!(err.contains("course.toml"), "{err}");
    }

    #[test]
    fn canvas_section_is_optional() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = Workspace::init(tmp.path()).unwrap();
        assert_eq!(ws.canvas().unwrap(), CanvasConfig::default());
        fs::write(
            tmp.path().join(WORKSPACE_FILE),
            "[canvas]\nbase_url = 'https://x.instructure.com'\n",
        )
        .unwrap();
        assert_eq!(
            ws.canvas().unwrap().base_url.as_deref(),
            Some("https://x.instructure.com")
        );
    }
}
