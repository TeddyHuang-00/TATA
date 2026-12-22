//! TATA's operations as one typed API.
//!
//! The desktop app, the `tata` CLI, and the `tata mcp` server all go through
//! [`Service`], so every front end can do the same things and reports them
//! the same way. Writes record which front end made them
//! ([`Source`](tata_core::store::Source)) — the channel, never a person.

mod types;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Write as _,
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicU64},
};

use tata_canvas::{CanvasClient, SubmissionParams};
use tata_core::{
    edit::TomlFile,
    settings::Settings,
    store::{GradeOverride, Source, Stage as StoreStage, Submission},
    workspace::{Assignment, LibraryKind, Workspace},
};
pub use tata_llm::{
    catalog::{ModelInfo, Preset},
    probe::TestReport,
};
use tata_pipeline::{ConvertRecord, Event, ItemStatus, Pipeline, Secrets, Sink};
use tokio_util::sync::CancellationToken;
pub use types::*;

#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error(transparent)]
    Pipeline(#[from] tata_pipeline::PipelineError),
    #[error(transparent)]
    Workspace(#[from] tata_core::workspace::WorkspaceError),
    #[error(transparent)]
    Store(#[from] tata_core::store::StoreError),
    #[error(transparent)]
    Canvas(#[from] tata_canvas::CanvasError),
    #[error(transparent)]
    Edit(#[from] tata_core::edit::EditError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, ServiceError>;

/// Stored results of a course's checked assignments, the assignments
/// left out, and the course's aggregate settings.
type CourseInputs = (
    Vec<tata_plagiarism::aggregate::AssignmentPairs>,
    Vec<AssignmentInfo>,
    Vec<UncheckedAssignment>,
    tata_plagiarism::aggregate::Config,
);

struct Job {
    status: JobStatus,
    cancel: CancellationToken,
}

/// Handle to a workspace for one front end.
#[derive(Clone)]
pub struct Service {
    pipeline: Pipeline,
    jobs: Arc<Mutex<BTreeMap<u64, Job>>>,
    next_job: Arc<AtomicU64>,
}

impl Service {
    /// Opens the workspace at `root` for the front end `source`.
    pub fn open(root: &Path, secrets: Arc<dyn Secrets>, source: Source) -> Result<Self> {
        let workspace = Workspace::open(root)?;
        Ok(Self::new(Pipeline::open(workspace, secrets, source)?))
    }

    pub fn new(pipeline: Pipeline) -> Self {
        Self {
            pipeline,
            jobs: Arc::new(Mutex::new(BTreeMap::new())),
            next_job: Arc::new(AtomicU64::new(1)),
        }
    }

    pub const fn pipeline(&self) -> &Pipeline {
        &self.pipeline
    }

    const fn workspace(&self) -> &Workspace {
        &self.pipeline.workspace
    }

    fn assignment(&self, key: AssignmentKey) -> Result<Assignment> {
        let ws = self.workspace();
        let course = ws.course(key.course_id)?;
        ws.assignments(&course)?
            .into_iter()
            .find(|a| a.id == key.assignment_id)
            .ok_or_else(|| {
                ServiceError::NotFound(format!("assignment {key} is not imported; import it first"))
            })
    }

    fn canvas(&self) -> Result<CanvasClient> {
        let url = self.workspace().canvas()?.base_url.ok_or_else(|| {
            ServiceError::Invalid(
                "the Canvas address is not set; add it in Settings → Canvas, or with \
                     `tata init --canvas ADDRESS`"
                    .into(),
            )
        })?;
        let token = self.pipeline.secrets.canvas_token().ok_or_else(|| {
            ServiceError::Invalid(tata_pipeline::missing_canvas_token(
                self.pipeline.secrets.as_ref(),
                "no Canvas access token is saved",
            ))
        })?;
        Ok(CanvasClient::new(&url, &token)?)
    }

    // ----- workspace and Canvas -----

    pub fn workspace_status(&self) -> Result<WorkspaceStatus> {
        let ws = self.workspace();
        let mut courses = Vec::new();
        for course in ws.courses()? {
            let assignments = ws
                .assignments(&course)?
                .into_iter()
                .map(|a| AssignmentInfo {
                    key: AssignmentKey {
                        course_id: course.id,
                        assignment_id: a.id,
                    },
                    source: WorkSource::of(&a),
                    name: a.name,
                })
                .collect();
            courses.push(CourseInfo {
                id: course.id,
                name: course.name,
                assignments,
            });
        }
        Ok(WorkspaceStatus {
            root: ws.root().display().to_string(),
            canvas_url: ws.canvas()?.base_url,
            canvas_token_set: self.pipeline.secrets.canvas_token().is_some(),
            canvas_token_source: self
                .pipeline
                .secrets
                .canvas_token_source()
                .map(|s| s.as_str().to_owned()),
            providers: ws.library_names(LibraryKind::Provider)?,
            rubrics: ws.library_names(LibraryKind::Rubric)?,
            prompts: ws.library_names(LibraryKind::Prompt)?,
            courses,
        })
    }

    /// Active Canvas courses, teaching ones first.
    pub async fn canvas_courses(&self, all: bool) -> Result<Vec<CanvasCourse>> {
        let mut courses: Vec<CanvasCourse> = self
            .canvas()?
            .courses()
            .await?
            .into_iter()
            .map(|c| CanvasCourse {
                teaching: c.is_teaching(),
                id: c.id,
                name: c.name,
            })
            .filter(|c| all || c.teaching)
            .collect();
        courses.sort_by(|a, b| b.teaching.cmp(&a.teaching).then(a.name.cmp(&b.name)));
        Ok(courses)
    }

    pub async fn canvas_assignments(&self, course_id: u64) -> Result<Vec<CanvasAssignment>> {
        let ws = self.workspace();
        let imported: Vec<u64> = ws
            .course(course_id)
            .ok()
            .and_then(|c| ws.assignments(&c).ok())
            .map_or_else(Vec::new, |list| list.into_iter().map(|a| a.id).collect());
        Ok(self
            .canvas()?
            .assignments(course_id)
            .await?
            .into_iter()
            .map(|a| CanvasAssignment {
                imported: imported.contains(&a.id),
                source: a.kind().into(),
                id: a.id,
                name: a.name,
                due_at: a.due_at,
                points_possible: a.points_possible,
            })
            .collect())
    }

    /// Adds the prompt suited to a discussion or quiz to the assignment's
    /// prompts, unless the assignment already chose its own.
    fn add_source_prompt(&self, assignment: &Assignment) -> Result<()> {
        let ws = self.workspace();
        let Some(name) = ws.prompt_for(assignment.source)? else {
            return Ok(());
        };
        let mut file = TomlFile::open(assignment.config_path())?;
        if file.get("grading", "prompts").is_some() {
            return Ok(());
        }
        let mut prompts = ws.settings(assignment)?.grading.prompts;
        if prompts.iter().any(|p| p == name) {
            return Ok(());
        }
        prompts.push(name.to_owned());
        let mut array = tata_core::edit::Array::new();
        for p in &prompts {
            array.push(p.as_str());
        }
        file.set("grading", "prompts", array)?;
        file.save()?;
        Ok(())
    }

    /// Saves a quiz's answers from its Student Analysis export (New Quizzes
    /// or classic): the questions with their variants, and each student's
    /// answers, ready to convert and grade per question. The report replaces
    /// every student's saved files. An assignment not yet known as a quiz
    /// becomes one, unless students handed in files on it (likely the wrong
    /// assignment).
    pub fn import_quiz_report(&self, key: AssignmentKey, path: &Path) -> Result<QuizImport> {
        use tata_core::{quiz, workspace::Source};
        let mut assignment = self.assignment(key)?;
        if self.pipeline.store.run_lock(assignment.id)?.is_some() {
            return Err(ServiceError::Invalid(format!(
                "{key} is running; wait for it to finish or cancel it first"
            )));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))?;
        let report = tata_canvas::quiz_report::parse(&assignment.name, &text)
            .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))?;
        let raw = assignment.raw_dir();
        let student_dirs: Vec<std::path::PathBuf> = std::fs::read_dir(&raw)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|d| {
                d.file_name()
                    .to_str()
                    .is_some_and(|n| n.parse::<u64>().is_ok())
            })
            .map(|d| d.path())
            .collect();
        if !matches!(assignment.source, Source::Quiz { .. }) {
            let handed_in = student_dirs
                .iter()
                .filter(|dir| !dir.join(quiz::FILE).is_file())
                .count();
            if handed_in > 0 {
                return Err(ServiceError::Invalid(format!(
                    "{key} has files {handed_in} student(s) handed in, so it is not a quiz; \
                     import the report into the quiz's own assignment"
                )));
            }
            assignment = self
                .workspace()
                .set_source(&assignment, Source::Quiz { quiz_id: None })?;
            self.add_source_prompt(&assignment)?;
        }
        write_json(
            &assignment.dir.join(quiz::QUESTIONS_FILE),
            &report.questions,
        )?;
        // The report is the whole truth: no student keeps older files.
        for dir in &student_dirs {
            std::fs::remove_dir_all(dir)
                .map_err(|e| ServiceError::Invalid(format!("{}: {e}", dir.display())))?;
        }
        let mut blank_answers = 0;
        let mut submissions = Vec::with_capacity(report.students.len());
        for student in &report.students {
            blank_answers += student
                .answers
                .answers
                .iter()
                .filter(|a| a.is_blank())
                .count();
            write_json(
                &raw.join(student.student_id.to_string()).join(quiz::FILE),
                &student.answers,
            )?;
            submissions.push(tata_canvas::models::Submission {
                user_id: student.student_id,
                user: Some(tata_canvas::models::User {
                    id: student.student_id,
                    name: student.name.clone(),
                    sortable_name: String::new(),
                }),
                submitted_at: student.answers.submitted_at.clone(),
                workflow_state: "submitted".to_owned(),
                ..tata_canvas::models::Submission::default()
            });
        }
        tata_canvas::fetch::record_metadata(&self.pipeline.store, &assignment, &submissions)?;
        Ok(QuizImport {
            key,
            questions: report
                .questions
                .slots
                .iter()
                .map(|s| QuizQuestion {
                    label: s.label.clone(),
                    variants: s.variants.len(),
                    points: s.points,
                })
                .collect(),
            students: report.students.len(),
            blank_answers,
        })
    }

    /// The quiz's reference answers: written as a skeleton (every question
    /// and version, answers blank) when there is none yet, then checked for
    /// what is still missing.
    pub fn quiz_key(&self, key: AssignmentKey) -> Result<QuizKey> {
        use tata_core::quiz::{self, Key, Questions};
        let assignment = self.assignment(key)?;
        let questions: Questions =
            std::fs::read_to_string(assignment.dir.join(quiz::QUESTIONS_FILE))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .ok_or_else(|| {
                    ServiceError::Invalid(format!(
                        "{key} has no quiz questions yet; import the quiz report first"
                    ))
                })?;
        let path = assignment.dir.join(quiz::KEY_FILE);
        let created = !path.exists();
        if created {
            std::fs::write(&path, quiz::key_skeleton(&questions))
                .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))?;
        }
        let parsed = Key::read(&assignment.dir).map_err(ServiceError::Invalid)?;
        Ok(QuizKey {
            key,
            path: path.display().to_string(),
            created,
            missing: parsed.gaps(&questions),
        })
    }

    /// Writes a question's reference answer (`item: None`), or one
    /// version's; an empty answer removes it. Answers it changes are graded
    /// again on the next run.
    pub fn set_quiz_answer(
        &self,
        key: AssignmentKey,
        label: &str,
        item: Option<&str>,
        answer: &str,
    ) -> Result<QuizKey> {
        use tata_core::quiz::{self, Key, Questions};
        let assignment = self.assignment(key)?;
        let questions: Questions =
            std::fs::read_to_string(assignment.dir.join(quiz::QUESTIONS_FILE))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .ok_or_else(|| {
                    ServiceError::Invalid(format!("{key} has no quiz questions yet; fetch first"))
                })?;
        let Some(slot) = questions.slots.iter().find(|s| s.label == label) else {
            return Err(ServiceError::Invalid(format!(
                "{key} has no question {label}"
            )));
        };
        if let Some(item) = item
            && !slot.variants.iter().any(|v| v.item_id == item)
        {
            return Err(ServiceError::Invalid(format!(
                "{label} has no version {item}"
            )));
        }
        let mut written = Key::read(&assignment.dir).map_err(ServiceError::Invalid)?;
        written.set(label, item, answer);
        written
            .write(&assignment.dir)
            .map_err(ServiceError::Invalid)?;
        Ok(QuizKey {
            key,
            path: assignment.dir.join(quiz::KEY_FILE).display().to_string(),
            created: false,
            missing: written.gaps(&questions),
        })
    }

    /// How each student took part in a discussion assignment, from the last
    /// fetch: posts, replies, words, lateness, and whether they meet the
    /// `discussion.*` requirements.
    pub fn participation(&self, key: AssignmentKey) -> Result<Participation> {
        use tata_core::discussion::{self, Posts};
        let assignment = self.assignment(key)?;
        if !matches!(
            assignment.source,
            tata_core::workspace::Source::Discussion { .. }
        ) {
            return Err(ServiceError::Invalid(format!(
                "{key} is not graded from a discussion; link a topic first"
            )));
        }
        let rules = self.workspace().settings(&assignment)?.discussion;
        let thread: Option<discussion::Thread> =
            std::fs::read_to_string(assignment.dir.join(discussion::THREAD_FILE))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
        let store = &self.pipeline.store;
        let on_roster: HashSet<u64> = store
            .submissions(assignment.id)?
            .into_iter()
            .map(|s| s.student_id)
            .collect();
        let mut students: Vec<ParticipationRow> = store
            .students(key.course_id)?
            .into_iter()
            .filter(|s| on_roster.contains(&s.id))
            .map(|student| {
                let path = assignment
                    .raw_dir()
                    .join(student.id.to_string())
                    .join(discussion::FILE);
                let posts: Posts = std::fs::read_to_string(path)
                    .ok()
                    .and_then(|t| serde_json::from_str(&t).ok())
                    .unwrap_or_default();
                participation_row(&student, &posts, thread.as_ref(), rules)
            })
            .collect();
        students.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Participation {
            key,
            topic: thread.map(|t| t.topic),
            required_posts: rules.required_posts,
            required_replies: rules.required_replies,
            min_words: rules.min_words,
            students,
        })
    }

    /// The whole discussion a discussion assignment grades, as Markdown,
    /// each reply under what it answers, from the last fetch. `student`'s
    /// entries are marked.
    pub fn discussion_thread(&self, key: AssignmentKey, student: Option<u64>) -> Result<String> {
        use tata_core::discussion::{THREAD_FILE, Thread};
        let assignment = self.assignment(key)?;
        if !matches!(
            assignment.source,
            tata_core::workspace::Source::Discussion { .. }
        ) {
            return Err(ServiceError::Invalid(format!(
                "{key} is not graded from a discussion; link a topic first"
            )));
        }
        let text = std::fs::read_to_string(assignment.dir.join(THREAD_FILE)).map_err(|_| {
            ServiceError::Invalid(format!("{key}: the discussion has not been fetched yet"))
        })?;
        let thread: Thread = serde_json::from_str(&text)
            .map_err(|e| ServiceError::Invalid(format!("{THREAD_FILE}: {e}; fetch again")))?;
        Ok(tata_convert::discussion::render_thread(&thread, student))
    }

    /// A course's discussion topics (announcements left out), with the
    /// workspace assignments graded from each.
    pub async fn canvas_discussions(&self, course_id: u64) -> Result<Vec<CanvasDiscussion>> {
        let ws = self.workspace();
        let local = ws
            .course(course_id)
            .ok()
            .and_then(|c| ws.assignments(&c).ok())
            .unwrap_or_default();
        Ok(self
            .canvas()?
            .discussion_topics(course_id)
            .await?
            .into_iter()
            .map(|t| CanvasDiscussion {
                used_by: local
                    .iter()
                    .filter(|a| {
                        a.source == tata_core::workspace::Source::Discussion { topic_id: t.id }
                    })
                    .map(|a| AssignmentKey {
                        course_id,
                        assignment_id: a.id,
                    })
                    .collect(),
                id: t.id,
                title: t.title,
                assignment_id: t.assignment_id,
                group: t.group_category_id.is_some(),
                published: t.published,
            })
            .collect())
    }

    /// Grades an assignment from a discussion topic's posts (`Some`), or
    /// from what students hand in on the assignment again (`None`). The next
    /// fetch replaces the students' files.
    pub async fn link_discussion(
        &self,
        key: AssignmentKey,
        topic_id: Option<u64>,
    ) -> Result<AssignmentInfo> {
        let assignment = self.canvas_assignment(key)?;
        if self.pipeline.store.run_lock(assignment.id)?.is_some() {
            return Err(ServiceError::Invalid(format!(
                "{key} is running; wait for it to finish or cancel it first"
            )));
        }
        let source = match topic_id {
            Some(topic_id) => {
                // Fails with a clear message when the topic is not there.
                let topic = self
                    .canvas()?
                    .discussion_topic(key.course_id, topic_id)
                    .await?;
                if topic.is_announcement {
                    return Err(ServiceError::Invalid(format!(
                        "{topic_id} is an announcement, not a discussion"
                    )));
                }
                tata_core::workspace::Source::Discussion { topic_id }
            }
            None => tata_core::workspace::Source::Submission,
        };
        let changed = self.workspace().set_source(&assignment, source)?;
        self.add_source_prompt(&changed)?;
        Ok(AssignmentInfo {
            key,
            source: WorkSource::of(&changed),
            name: changed.name,
        })
    }

    /// Imports a discussion topic that no Canvas assignment grades, to read
    /// participation and draft feedback; nothing is ever published for it.
    /// A graded topic is imported through its assignment instead.
    pub async fn import_topic(&self, course_id: u64, topic_id: u64) -> Result<AssignmentInfo> {
        let canvas = self.canvas()?;
        let course = canvas
            .courses()
            .await?
            .into_iter()
            .find(|c| c.id == course_id)
            .ok_or_else(|| {
                ServiceError::NotFound(format!(
                    "course {course_id} is not among your active courses"
                ))
            })?;
        let topic = canvas.discussion_topic(course_id, topic_id).await?;
        if topic.is_announcement {
            return Err(ServiceError::Invalid(format!(
                "{topic_id} is an announcement, not a discussion"
            )));
        }
        if let Some(assignment_id) = topic.assignment_id {
            return Err(ServiceError::Invalid(format!(
                "'{}' is graded by assignment {assignment_id}; import {course_id}/{assignment_id} \
                 instead, so grades can be published",
                topic.title
            )));
        }
        // The topic takes its own id locally; an assignment with the same id
        // would share its grades.
        if canvas
            .assignments(course_id)
            .await?
            .iter()
            .any(|a| a.id == topic_id)
        {
            return Err(ServiceError::Invalid(format!(
                "assignment {topic_id} of this course has the same id as the topic; link the \
                 topic to an assignment instead"
            )));
        }
        let ws = self.workspace();
        let local = ws.add_course(course.id, &course.name)?;
        let added = ws.add_standalone_topic(&local, topic_id, &topic.title)?;
        self.add_source_prompt(&added)?;
        Ok(AssignmentInfo {
            key: AssignmentKey {
                course_id,
                assignment_id: topic_id,
            },
            source: WorkSource::of(&added),
            name: added.name,
        })
    }

    /// A course's Canvas assignments in one module and/or whose title
    /// contains some text.
    pub async fn find_canvas_assignments(
        &self,
        course_id: u64,
        filter: &AssignmentFilter,
    ) -> Result<Vec<CanvasAssignment>> {
        let in_module = match filter.module.as_deref().map(str::trim) {
            Some(module) => {
                let id = self.find_module(course_id, module).await?;
                Some(self.canvas()?.module_assignment_ids(course_id, id).await?)
            }
            None => None,
        };
        let needle = filter
            .search
            .as_deref()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());
        Ok(self
            .canvas_assignments(course_id)
            .await?
            .into_iter()
            .filter(|a| in_module.as_ref().is_none_or(|ids| ids.contains(&a.id)))
            .filter(|a| {
                needle
                    .as_ref()
                    .is_none_or(|n| a.name.to_lowercase().contains(n))
            })
            .collect())
    }

    /// A module by id, else by a unique part of its name.
    async fn find_module(&self, course_id: u64, module: &str) -> Result<u64> {
        let modules = self.canvas()?.modules(course_id).await?;
        if let Ok(id) = module.parse::<u64>()
            && modules.iter().any(|m| m.id == id)
        {
            return Ok(id);
        }
        let wanted = module.to_lowercase();
        let exact: Vec<_> = modules
            .iter()
            .filter(|m| m.name.trim().to_lowercase() == wanted)
            .collect();
        // Exact name, then the text as whole words ("Module 1" is not
        // "Module 15"), then any part of the name.
        let words: Vec<_> = modules
            .iter()
            .filter(|m| contains_words(&m.name.to_lowercase(), &wanted))
            .collect();
        let found: Vec<_> = if !exact.is_empty() {
            exact
        } else if !words.is_empty() {
            words
        } else {
            modules
                .iter()
                .filter(|m| m.name.to_lowercase().contains(&wanted))
                .collect()
        };
        match found.as_slice() {
            [only] => Ok(only.id),
            [] => Err(ServiceError::NotFound(format!(
                "no module '{module}' in course {course_id}"
            ))),
            many => Err(ServiceError::Invalid(format!(
                "'{module}' matches several modules: {}; give its id or more of its name",
                many.iter()
                    .map(|m| format!("{} ({})", m.name, m.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// Adds a Canvas assignment (and its course) to the workspace.
    pub async fn import_assignment(&self, key: AssignmentKey) -> Result<AssignmentInfo> {
        let canvas = self.canvas()?;
        let course = canvas
            .courses()
            .await?
            .into_iter()
            .find(|c| c.id == key.course_id)
            .ok_or_else(|| {
                ServiceError::NotFound(format!(
                    "course {} is not among your active courses",
                    key.course_id
                ))
            })?;
        let assignment = canvas.assignment(key.course_id, key.assignment_id).await?;
        let ws = self.workspace();
        let local = ws.add_course(course.id, &course.name)?;
        let source = WorkSource::from(assignment.kind());
        let added =
            ws.add_assignment_from(&local, assignment.id, &assignment.name, source.into())?;
        self.add_source_prompt(&added)?;
        // So the rubric on Canvas can be offered before the first fetch.
        tata_canvas::fetch::save_attached_rubric(
            &added.dir,
            tata_canvas::rubric::CanvasRubric::attached(&assignment).as_ref(),
        )
        .await
        .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        Ok(AssignmentInfo {
            key,
            source: WorkSource::of(&added),
            name: added.name,
        })
    }

    // ----- one assignment -----

    /// The assignment, refused when it has nothing on Canvas to read or
    /// change (an ungraded topic imported on its own).
    fn canvas_assignment(&self, key: AssignmentKey) -> Result<Assignment> {
        let assignment = self.assignment(key)?;
        if assignment.standalone {
            return Err(ServiceError::Invalid(format!(
                "'{}' is an ungraded discussion topic with no Canvas assignment: there is \
                 nothing on Canvas to read or change for it. Its grades and feedback stay here \
                 (export them, or link the topic to an assignment that grades it).",
                assignment.name
            )));
        }
        Ok(assignment)
    }

    pub fn grading_setup(&self, key: AssignmentKey) -> Result<GradingSetup> {
        let assignment = self.assignment(key)?;
        let settings = self.workspace().settings(&assignment)?;
        let canvas_rubric = read_json::<tata_canvas::rubric::CanvasRubric>(
            &assignment
                .dir
                .join("canvas")
                .join(tata_canvas::rubric::ATTACHED_FILE),
        )
        .map(|canvas| {
            self.canvas_rubric_info(&assignment, settings.grading.rubric.as_deref(), &canvas)
        });
        Ok(GradingSetup {
            canvas_rubric,
            missing: settings
                .missing_for_grading()
                .into_iter()
                .map(str::to_owned)
                .collect(),
            rubric: settings.grading.rubric,
            provider: settings.grading.provider,
            prompts: settings.grading.prompts,
            max_parallel: settings.grading.max_parallel,
            visual_evaluation: settings.processing.visual_evaluation,
        })
    }

    /// Writes the given settings into the assignment's own file; checks
    /// library names and ranges first.
    pub fn set_grading_setup(
        &self,
        key: AssignmentKey,
        patch: &SettingsPatch,
    ) -> Result<GradingSetup> {
        let assignment = self.assignment(key)?;
        let ws = self.workspace();
        let known = |kind, name: &str| -> Result<()> {
            if ws.library_names(kind)?.iter().any(|n| n == name) {
                Ok(())
            } else {
                Err(ServiceError::Invalid(format!(
                    "no {kind:?} named '{name}' in the library"
                )))
            }
        };
        let mut file = TomlFile::open(assignment.config_path())?;
        if let Some(rubric) = &patch.rubric {
            known(LibraryKind::Rubric, rubric)?;
            file.set("grading", "rubric", rubric.as_str())?;
        }
        if let Some(provider) = &patch.provider {
            known(LibraryKind::Provider, provider)?;
            file.set("grading", "provider", provider.as_str())?;
        }
        if let Some(prompts) = &patch.prompts {
            for p in prompts {
                known(LibraryKind::Prompt, p)?;
            }
            let mut array = tata_core::edit::Array::new();
            for p in prompts {
                array.push(p.as_str());
            }
            file.set("grading", "prompts", array)?;
        }
        if let Some(n) = patch.max_parallel {
            if !(1..=64).contains(&n) {
                return Err(ServiceError::Invalid("max_parallel must be 1–64".into()));
            }
            file.set("grading", "max_parallel", i64::from(n))?;
        }
        if let Some(visual) = patch.visual_evaluation {
            file.set("processing", "visual_evaluation", visual)?;
        }
        file.save()?;
        self.grading_setup(key)
    }

    /// The settings file of `level`, and the settings in effect there.
    fn level_file(&self, level: SettingsLevel) -> Result<(std::path::PathBuf, Settings)> {
        let ws = self.workspace();
        Ok(match level {
            SettingsLevel::Workspace => (ws.config_path(), ws.default_settings()?),
            SettingsLevel::Course { course_id } => {
                let course = ws.course(course_id)?;
                (course.config_path(), ws.course_settings(&course)?)
            }
            SettingsLevel::Assignment {
                course_id,
                assignment_id,
            } => {
                let assignment = self.assignment(AssignmentKey {
                    course_id,
                    assignment_id,
                })?;
                (assignment.config_path(), ws.settings(&assignment)?)
            }
        })
    }

    /// Every setting in effect at `level`, and which ones that level sets.
    pub fn settings_at(&self, level: SettingsLevel) -> Result<SettingsView> {
        let (path, settings) = self.level_file(level)?;
        let file = TomlFile::open(&path)?;
        let effective = serde_json::to_value(&settings)
            .map_err(|e| ServiceError::Invalid(format!("cannot encode settings: {e}")))?;
        let mut set_here = Vec::new();
        for section in tata_core::settings::SECTIONS {
            if let Some(serde_json::Value::Object(fields)) = effective.get(section) {
                for key in fields.keys() {
                    if file.get(section, key).is_some() {
                        set_here.push(format!("{section}.{key}"));
                    }
                }
            }
        }
        Ok(SettingsView {
            level,
            effective,
            set_here,
            issues: settings.issues().iter().map(ToString::to_string).collect(),
        })
    }

    /// Sets `section.key` (e.g. `plagiarism.display_threshold`) at `level`, or
    /// with `None` removes it so the level above applies. A value the
    /// settings cannot take is refused and the file left as it was.
    pub fn set_setting(
        &self,
        level: SettingsLevel,
        field: &str,
        value: Option<&serde_json::Value>,
    ) -> Result<SettingsView> {
        let (section, key) = field
            .split_once('.')
            .filter(|(section, key)| {
                tata_core::settings::SECTIONS.contains(section) && !key.is_empty()
            })
            .ok_or_else(|| {
                ServiceError::Invalid(format!(
                    "'{field}' is not a setting; use section.key with a section of {}",
                    tata_core::settings::SECTIONS.join(", ")
                ))
            })?;
        if let Some(value) = value {
            self.check_library_value(field, value)?;
        }
        let (path, _) = self.level_file(level)?;
        let before = std::fs::read_to_string(&path).ok();
        let mut file = TomlFile::open(&path)?;
        match value {
            Some(value) => {
                let toml: tata_core::edit::Value = match value {
                    serde_json::Value::Object(_) | serde_json::Value::Null => None,
                    other => other.to_string().parse().ok(),
                }
                .ok_or_else(|| {
                    ServiceError::Invalid(format!(
                        "{field}: give a string, number, true/false, or a list of them"
                    ))
                })?;
                file.set(section, key, toml)?;
            }
            None => {
                file.remove(section, key);
            }
        }
        file.save()?;
        let checked = self
            .level_file(level)
            .map(|(_, settings)| settings.issues());
        let problem = match checked {
            Err(e) => Some(e.to_string()),
            Ok(issues) => issues
                .iter()
                .find(|i| i.field == field)
                .map(ToString::to_string),
        };
        if let Some(problem) = problem {
            match before {
                Some(text) => std::fs::write(&path, text)?,
                None => std::fs::remove_file(&path)?,
            }
            return Err(ServiceError::Invalid(format!(
                "{field} was not changed: {problem}"
            )));
        }
        self.settings_at(level)
    }

    /// Library names in `grading.rubric`, `grading.provider`, and
    /// `grading.prompts` must exist.
    fn check_library_value(&self, field: &str, value: &serde_json::Value) -> Result<()> {
        let kind = match field {
            "grading.rubric" => LibraryKind::Rubric,
            "grading.provider" => LibraryKind::Provider,
            "grading.prompts" => LibraryKind::Prompt,
            _ => return Ok(()),
        };
        let names: Vec<&str> = match value {
            serde_json::Value::String(name) => vec![name.as_str()],
            serde_json::Value::Array(items) => items.iter().filter_map(|v| v.as_str()).collect(),
            _ => Vec::new(),
        };
        let known = self.workspace().library_names(kind)?;
        names
            .iter()
            .find(|n| !known.iter().any(|k| k == *n))
            .map_or(Ok(()), |missing| {
                Err(ServiceError::Invalid(format!(
                    "no {kind:?} named '{missing}' in the library"
                )))
            })
    }

    pub fn assignment_status(&self, key: AssignmentKey) -> Result<AssignmentStatus> {
        let assignment = self.assignment(key)?;
        let store = &self.pipeline.store;
        let grading = self.grading_setup(key)?;
        let rubric = grading
            .rubric
            .as_deref()
            .and_then(|r| self.workspace().rubric(r).ok());
        let submissions = store.submissions(assignment.id)?;
        let converts = store.stage_results(assignment.id, StoreStage::Convert)?;
        let grade_records = tata_pipeline::load_grades(&self.pipeline, assignment.id)?;
        let grade_results = store.stage_results(assignment.id, StoreStage::Grade)?;
        let reviewed = store.reviewed(assignment.id)?;
        let mut students = Vec::new();
        for student in store.students(assignment.course_id)? {
            let Some(sub) = submissions.iter().find(|s| s.student_id == student.id) else {
                continue;
            };
            let converted = converts.iter().find(|r| r.student_id == student.id).map_or(
                StageState::Pending,
                |r| match &r.outcome {
                    Ok(v) => StageState::Done {
                        warnings: serde_json::from_value::<ConvertRecord>(v.clone())
                            .map_or_else(|_| Vec::new(), |c| c.warnings),
                    },
                    Err(e) => StageState::Failed { error: e.clone() },
                },
            );
            let grade_state = grade_results
                .iter()
                .find(|r| r.student_id == student.id)
                .map_or(StageState::Pending, |r| match &r.outcome {
                    Ok(_) => StageState::Done {
                        warnings: Vec::new(),
                    },
                    Err(e) => StageState::Failed { error: e.clone() },
                });
            let (mut total, mut max_score) = (None, None);
            if let (Some(rubric), Some((_, record))) = (
                &rubric,
                grade_records.iter().find(|(id, _)| *id == student.id),
            ) && let Ok(scored) = tata_pipeline::score_student(
                store,
                rubric,
                assignment.id,
                student.id,
                &record.response,
            )? {
                total = Some(scored.report.total);
                max_score = Some(scored.report.max);
            }
            students.push(StudentStatus {
                student_id: student.id,
                name: student.display_name().to_owned(),
                submitted: sub.submitted_at.is_some(),
                late: sub.late,
                missing: sub.missing,
                converted,
                graded: grade_state,
                score: total,
                max_score,
                edited: store
                    .overrides(assignment.id, student.id)?
                    .into_iter()
                    .map(edit_info)
                    .collect(),
                reviewed: reviewed.contains(&student.id),
            });
        }
        students.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(AssignmentStatus {
            key,
            name: assignment.name.clone(),
            source: WorkSource::of(&assignment),
            grading,
            running_in: store
                .run_lock(assignment.id)?
                .map(|l| l.source.as_str().to_owned()),
            grades_hidden: None,
            students,
        })
    }

    /// How far each assignment of a course has come. Reads only what is here.
    pub fn course_progress(&self, course_id: u64) -> Result<CourseProgress> {
        let course = self.workspace().course(course_id)?;
        let assignments = self
            .workspace()
            .assignments(&course)?
            .iter()
            .map(|a| self.assignment_progress(a))
            .collect::<Result<_>>()?;
        Ok(CourseProgress {
            course_id,
            name: course.name,
            assignments,
        })
    }

    fn assignment_progress(&self, assignment: &Assignment) -> Result<AssignmentProgress> {
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let status = self.assignment_status(key)?;
        let count =
            |f: &dyn Fn(&StudentStatus) -> bool| status.students.iter().filter(|s| f(s)).count();
        let failed = |state: &StageState| matches!(state, StageState::Failed { .. });
        let scores: Vec<f64> = status.students.iter().filter_map(|s| s.score).collect();
        #[allow(clippy::cast_precision_loss)]
        let mean = (!scores.is_empty()).then(|| scores.iter().sum::<f64>() / scores.len() as f64);
        Ok(AssignmentProgress {
            key,
            name: status.name.clone(),
            rubric: status.grading.rubric.clone(),
            students: status.students.len(),
            submitted: count(&|s| s.submitted),
            graded: scores.len(),
            failed: count(&|s| failed(&s.converted) || failed(&s.graded)),
            reviewed: count(&|s| s.reviewed && s.score.is_some()),
            sent: last_posted(&assignment.dir.join("canvas").join("publish.json")).len(),
            mean,
            max_score: status.students.iter().find_map(|s| s.max_score),
        })
    }

    /// Settings problems (warnings, never fatal) for an assignment's run.
    pub fn settings_issues(&self, key: AssignmentKey) -> Result<Vec<String>> {
        let assignment = self.assignment(key)?;
        Ok(self
            .workspace()
            .settings(&assignment)?
            .issues()
            .into_iter()
            .map(|i| i.to_string())
            .collect())
    }

    pub fn submission(&self, key: AssignmentKey, student_id: u64) -> Result<SubmissionView> {
        let assignment = self.assignment(key)?;
        let markdown_path = assignment.processed_dir().join(format!("{student_id}.md"));
        let markdown = std::fs::read_to_string(&markdown_path).map_err(|_| {
            ServiceError::NotFound(format!(
                "student {student_id} has no converted submission; run convert first"
            ))
        })?;
        let list = |dir: &Path| -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(std::result::Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        Ok(SubmissionView {
            student_id,
            name: self.student_name(assignment.course_id, student_id),
            markdown,
            files: list(&assignment.raw_dir().join(student_id.to_string())),
            images: list(&assignment.screenshots_dir().join(student_id.to_string())),
        })
    }

    fn student_name(&self, course_id: u64, student_id: u64) -> String {
        self.pipeline
            .store
            .students(course_id)
            .ok()
            .and_then(|all| all.into_iter().find(|s| s.id == student_id))
            .map_or_else(|| student_id.to_string(), |s| s.display_name().to_owned())
    }

    /// A submitter's roster name, or Canvas's when they are not on the local
    /// roster yet.
    fn submitter_name(
        &self,
        course_id: u64,
        submitter: &tata_canvas::publish::UngradedSubmitter,
    ) -> String {
        let local = self.student_name(course_id, submitter.student_id);
        match &submitter.name {
            Some(name) if local == submitter.student_id.to_string() => name.clone(),
            _ => local,
        }
    }

    pub fn grade(&self, key: AssignmentKey, student_id: u64) -> Result<GradeView> {
        let assignment = self.assignment(key)?;
        let rubric_name = self.grading_setup(key)?.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let rubric = self.workspace().rubric(&rubric_name)?;
        let (_, record) = tata_pipeline::load_grades(&self.pipeline, assignment.id)?
            .into_iter()
            .find(|(id, _)| *id == student_id)
            .ok_or_else(|| {
                ServiceError::NotFound(format!("student {student_id} is not graded yet"))
            })?;
        let reviewed = self.pipeline.store.reviewed(assignment.id)?;
        self.grade_view(&assignment, &rubric, student_id, &record, &reviewed)
    }

    /// One student's grade as shown, from their stored record.
    fn grade_view(
        &self,
        assignment: &Assignment,
        rubric: &tata_core::rubric::Rubric,
        student_id: u64,
        record: &tata_pipeline::GradeRecord,
        reviewed: &std::collections::BTreeSet<u64>,
    ) -> Result<GradeView> {
        let store = &self.pipeline.store;
        let scored = tata_pipeline::score_student(
            store,
            rubric,
            assignment.id,
            student_id,
            &record.response,
        )?
        .map_err(|e| ServiceError::Invalid(format!("{e}; regrade this student")))?;
        let overrides = store.overrides(assignment.id, student_id)?;
        let criteria = rubric
            .criteria
            .iter()
            .zip(&scored.report.rows)
            .map(|(criterion, row)| {
                let model = record.response.get(&row.slug);
                CriterionGrade {
                    criterion: row.slug.clone(),
                    name: criterion.name.clone(),
                    description: criterion.desc.clone(),
                    levels: criterion
                        .levels()
                        .iter()
                        .rev()
                        .map(|l| l.label.to_owned())
                        .collect(),
                    rating: row.rating.clone(),
                    model_rating: model.map_or_else(String::new, |g| g.rating.clone()),
                    feedback: row.feedback.clone(),
                    model_feedback: model.and_then(|g| g.feedback.clone()),
                    model_reasoning: model.and_then(|g| g.chain_of_thought.clone()),
                    each: criterion.each.as_ref().map(each_summary),
                    items: model
                        .into_iter()
                        .flat_map(|g| &g.items)
                        .map(|i| ItemGrade {
                            item: i.item.clone(),
                            rating: i.rating.clone(),
                        })
                        .collect(),
                    points: row.points,
                    max_points: row.max_points,
                    edit: overrides
                        .iter()
                        .find(|o| o.criterion == row.slug)
                        .cloned()
                        .map(edit_info),
                }
            })
            .collect();
        Ok(GradeView {
            student_id,
            name: self.student_name(assignment.course_id, student_id),
            total: scored.report.total,
            max: scored.report.max,
            reviewed: reviewed.contains(&student_id),
            criteria,
        })
    }

    /// One quiz question across the class: its versions, the criteria that
    /// grade it, and every student's answer with their grade on them.
    pub fn question_review(&self, key: AssignmentKey, label: &str) -> Result<QuestionReview> {
        use tata_core::quiz::{self, Answers, Questions};
        let assignment = self.assignment(key)?;
        let questions: Questions =
            std::fs::read_to_string(assignment.dir.join(quiz::QUESTIONS_FILE))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .ok_or_else(|| {
                    ServiceError::Invalid(format!(
                        "{key} has no quiz questions yet; import the quiz report first"
                    ))
                })?;
        let labels: Vec<String> = questions.slots.iter().map(|s| s.label.clone()).collect();
        let slot = questions
            .slots
            .into_iter()
            .find(|s| s.label.eq_ignore_ascii_case(label.trim()))
            .ok_or_else(|| {
                ServiceError::NotFound(format!(
                    "no question {label}; this quiz has {}",
                    labels.join(", ")
                ))
            })?;
        let rubric = match self.grading_setup(key)?.rubric {
            Some(name) => Some(self.workspace().rubric(&name)?),
            None => None,
        };
        let slugs: Vec<String> = rubric
            .iter()
            .flat_map(|r| &r.criteria)
            .filter(|c| c.question_label().as_deref() == Some(slot.label.as_str()))
            .filter_map(|c| c.slug().ok())
            .collect();
        let grades: HashMap<u64, tata_pipeline::GradeRecord> =
            tata_pipeline::load_grades(&self.pipeline, assignment.id)?
                .into_iter()
                .collect();
        let reviewed = self.pipeline.store.reviewed(assignment.id)?;
        let mut students = Vec::new();
        let ids = std::fs::read_dir(assignment.raw_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.parse::<u64>().ok());
        for student_id in ids {
            let file = assignment
                .raw_dir()
                .join(student_id.to_string())
                .join(quiz::FILE);
            let Some(answers) = std::fs::read_to_string(file)
                .ok()
                .and_then(|t| serde_json::from_str::<Answers>(&t).ok())
            else {
                continue;
            };
            let answer = answers.answers.iter().find(|a| a.slot == slot.label);
            let criteria = match (&rubric, grades.get(&student_id)) {
                (Some(rubric), Some(record)) => self
                    .grade_view(&assignment, rubric, student_id, record, &reviewed)
                    .map_or_else(
                        |_| Vec::new(),
                        |g| {
                            g.criteria
                                .into_iter()
                                .filter(|c| slugs.contains(&c.criterion))
                                .collect()
                        },
                    ),
                _ => Vec::new(),
            };
            students.push(QuestionAnswer {
                student_id,
                name: self.student_name(assignment.course_id, student_id),
                item_id: answer.map_or_else(String::new, |a| a.item_id.clone()),
                answer: answer
                    .filter(|a| !a.is_blank())
                    .and_then(|a| a.answer.as_deref())
                    .map(tata_convert::html::to_markdown),
                reviewed: reviewed.contains(&student_id),
                criteria,
            });
        }
        students.sort_by(|a, b| a.name.cmp(&b.name));
        let written = tata_core::quiz::Key::read(&assignment.dir).unwrap_or_default();
        Ok(QuestionReview {
            key,
            reference: written.written(&slot.label, None),
            versions: slot
                .variants
                .into_iter()
                .map(|v| QuestionVersion {
                    prompt: tata_convert::html::to_markdown(&v.prompt),
                    reference: written.written(&slot.label, Some(&v.item_id)),
                    item_id: v.item_id,
                })
                .collect(),
            label: slot.label,
            labels,
            graded_by: slugs,
            students,
        })
    }

    // ----- submission status (late / missing / extended / excused) -----

    /// Every student's Canvas status with TATA's local grade. Reads Canvas,
    /// saves what it reads, then answers from the store.
    pub async fn submissions(&self, key: AssignmentKey) -> Result<Vec<SubmissionRow>> {
        let assignment = self.canvas_assignment(key)?;
        let canvas = self.canvas()?;
        // Content scores are shown on Canvas's scale, so its points are needed.
        let points_possible = canvas
            .assignment(assignment.course_id, assignment.id)
            .await?
            .points_possible;
        let subs = canvas
            .submissions(assignment.course_id, assignment.id)
            .await?;
        tata_canvas::fetch::record_metadata(&self.pipeline.store, &assignment, &subs)?;
        let mut rows = self.rows_from(&assignment, points_possible)?;
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(rows)
    }

    /// The rows last saved for this assignment, without reading Canvas.
    pub fn submissions_cached(&self, key: AssignmentKey) -> Result<Option<Vec<SubmissionRow>>> {
        // Canvas's points are unknown offline, so scores stay empty rather
        // than showing the local rubric's scale.
        let mut rows = self.rows_from(&self.assignment(key)?, None)?;
        if rows.is_empty() {
            return Ok(None);
        }
        rows.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(rows))
    }

    /// Sets one student's status. `days` is only accepted with `late`; the
    /// row is re-read afterwards so the caller can verify.
    pub async fn set_submission_status(
        &self,
        key: AssignmentKey,
        student_id: u64,
        status: &str,
        days: Option<f64>,
    ) -> Result<SubmissionStatusChange> {
        let seconds = match (status, days) {
            ("none" | "late" | "missing" | "extended" | "excused", None) => None,
            ("late", Some(days)) => Some(days_to_secs(days).ok_or_else(|| {
                ServiceError::Invalid(
                    "days must be a finite, non-negative number that fits in seconds".into(),
                )
            })?),
            (_, Some(_)) => {
                return Err(ServiceError::Invalid(format!(
                    "days only applies to 'late', not '{status}'"
                )));
            }
            (other, None) => {
                return Err(ServiceError::Invalid(format!(
                    "unknown status '{other}'; expected none, late, missing, extended, or excused"
                )));
            }
        };
        let assignment = self.canvas_assignment(key)?;
        let before = self.find_submission_row(&assignment, student_id).await?;
        let mut params = SubmissionParams::new().status(status);
        if let Some(seconds) = seconds {
            params = params.seconds_late(seconds);
        }
        self.canvas()?
            .update_submission(key.course_id, key.assignment_id, student_id, &params)
            .await?;
        let after = self.find_submission_row(&assignment, student_id).await?;
        self.log_changes(&assignment, &before, &after)?;
        let mut problems = Vec::new();
        if after.status != status {
            problems.push(format!("status is '{}', expected '{status}'", after.status));
        }
        if let Some(seconds) = seconds
            && u64::try_from(after.seconds_late).ok() != Some(seconds)
        {
            problems.push(format!(
                "seconds late is {}, expected {seconds}",
                after.seconds_late
            ));
        }
        if !problems.is_empty() {
            return Err(ServiceError::Invalid(format!(
                "Canvas did not apply the change for student {student_id}: {}",
                problems.join(", ")
            )));
        }
        Ok(SubmissionStatusChange {
            key,
            student_id,
            before,
            after,
        })
    }

    /// Previews several status changes, or with `confirm` sends them one by
    /// one, each re-read and verified. Every student is checked against
    /// Canvas before anything is sent; a failed write stops the batch.
    pub async fn set_submission_statuses(
        &self,
        key: AssignmentKey,
        requests: &[StatusRequest],
        confirm: bool,
    ) -> Result<StatusBatch> {
        for r in requests {
            check_status_request(r)?;
        }
        let rows = self.submissions(key).await?;
        let mut previews = Vec::with_capacity(requests.len());
        for r in requests {
            let before = rows
                .iter()
                .find(|row| row.student_id == r.student_id)
                .cloned()
                .ok_or_else(|| {
                    ServiceError::NotFound(format!(
                        "student {} is not in this assignment's submissions; nothing was sent",
                        r.student_id
                    ))
                })?;
            previews.push(StatusPreview {
                before,
                request: r.clone(),
            });
        }
        let mut changes = Vec::new();
        if confirm {
            for r in requests {
                changes.push(
                    self.set_submission_status(key, r.student_id, &r.status, r.days)
                        .await?,
                );
            }
        }
        Ok(StatusBatch {
            key,
            dry_run: !confirm,
            previews,
            changes,
        })
    }

    /// The change log written by [`Self::set_submission_status`].
    pub fn submission_changes(&self, key: AssignmentKey) -> Result<Vec<SubmissionChangeLine>> {
        let path = self.assignment(key)?.dir.join("logs").join(CHANGE_LOG);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))
            })
            .collect()
    }

    /// The cached rows with the roster names, local scores, and fetch state
    /// applied.
    fn rows_from(
        &self,
        assignment: &Assignment,
        canvas_points: Option<f64>,
    ) -> Result<Vec<SubmissionRow>> {
        let names: HashMap<u64, String> = self
            .pipeline
            .store
            .students(assignment.course_id)
            .map_or_else(
                |_| HashMap::new(),
                |all| {
                    all.into_iter()
                        .map(|s| (s.id, s.display_name().to_owned()))
                        .collect()
                },
            );
        let totals = self.content_scores(assignment, canvas_points)?;
        let graded: HashSet<u64> = tata_pipeline::load_grades(&self.pipeline, assignment.id)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        Ok(self
            .pipeline
            .store
            .submissions(assignment.id)?
            .iter()
            .map(|sub| {
                let mut row = submission_row(sub, &names, &totals);
                row.not_fetched = sub.submitted_at.is_some()
                    && !graded.contains(&sub.student_id)
                    && !has_local_files(assignment, sub.student_id);
                row
            })
            .collect())
    }

    async fn find_submission_row(
        &self,
        assignment: &Assignment,
        student_id: u64,
    ) -> Result<SubmissionRow> {
        self.submissions(AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        })
        .await?
        .into_iter()
        .find(|row| row.student_id == student_id)
        .ok_or_else(|| {
            ServiceError::NotFound(format!(
                "student {student_id} has no submission in this assignment on Canvas"
            ))
        })
    }

    /// Local grades mapped through publish's Canvas scale, so each score is
    /// exactly what publishing would send. Missing settings, Canvas points,
    /// or a stale grade simply leave the column empty.
    fn content_scores(
        &self,
        assignment: &Assignment,
        canvas_points: Option<f64>,
    ) -> Result<HashMap<u64, f64>> {
        let Ok(settings) = self.workspace().settings(assignment) else {
            return Ok(HashMap::new());
        };
        let Some(rubric_name) = settings.grading.rubric else {
            return Ok(HashMap::new());
        };
        let Some(points_possible) = canvas_points.filter(|points| *points > 0.0) else {
            return Ok(HashMap::new());
        };
        // The same labels publish puts on Canvas (Correct/Partial/Incorrect
        // for coding work).
        let coding = settings.publish.labels.coding(&settings.grading.prompts);
        let rubric = self.workspace().rubric(&rubric_name)?;
        let Ok(criteria) = tata_canvas::publish::build_criteria(&rubric, points_possible, coding)
        else {
            return Ok(HashMap::new());
        };
        let store = &self.pipeline.store;
        let mut totals = HashMap::new();
        for (id, record) in tata_pipeline::load_grades(&self.pipeline, assignment.id)? {
            let Ok(scored) =
                tata_pipeline::score_student(store, &rubric, assignment.id, id, &record.response)?
            else {
                continue;
            };
            let sum = scored
                .report
                .rows
                .iter()
                .zip(&criteria)
                .map(|(row, criterion)| criterion.points_for(&row.rating))
                .sum::<Option<f64>>();
            if let Some(sum) = sum {
                totals.insert(id, (sum * 100.0).round() / 100.0);
            }
        }
        Ok(totals)
    }

    /// Appends one line per changed field; a write that changed nothing or
    /// failed logs nothing.
    fn log_changes(
        &self,
        assignment: &Assignment,
        before: &SubmissionRow,
        after: &SubmissionRow,
    ) -> Result<()> {
        let mut lines = Vec::new();
        let at = now_secs();
        let source = self.pipeline.source.as_str().to_owned();
        let mut push = |field: &str, old: serde_json::Value, new: serde_json::Value| {
            lines.push(SubmissionChangeLine {
                at,
                source: source.clone(),
                student_id: before.student_id,
                field: field.to_owned(),
                old,
                new,
            });
        };
        if before.status != after.status {
            push(
                "status",
                serde_json::json!(before.status),
                serde_json::json!(after.status),
            );
        }
        if before.seconds_late != after.seconds_late {
            push(
                "seconds_late",
                serde_json::json!(before.seconds_late),
                serde_json::json!(after.seconds_late),
            );
        }
        if (before.points_deducted - after.points_deducted).abs() > 1e-9 {
            push(
                "points_deducted",
                serde_json::json!(before.points_deducted),
                serde_json::json!(after.points_deducted),
            );
        }
        if lines.is_empty() {
            return Ok(());
        }
        let dir = assignment.dir.join("logs");
        std::fs::create_dir_all(&dir)?;
        let mut text = String::new();
        for line in &lines {
            let line = serde_json::to_string(line)
                .map_err(|e| ServiceError::Invalid(format!("cannot record the change: {e}")))?;
            text.push_str(&line);
            text.push('\n');
        }
        // One write keeps a crashed append from leaving half a line.
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(CHANGE_LOG))?
            .write_all(text.as_bytes())?;
        Ok(())
    }

    /// Changes (or with `clear`, restores) one criterion of a student's grade.
    pub fn set_override(
        &self,
        key: AssignmentKey,
        student_id: u64,
        request: &OverrideRequest,
    ) -> Result<GradeView> {
        let current = self.grade(key, student_id)?;
        let criterion = current
            .criteria
            .iter()
            .find(|c| c.criterion == request.criterion)
            .ok_or_else(|| {
                ServiceError::Invalid(format!(
                    "unknown criterion '{}'; expected one of: {}",
                    request.criterion,
                    current
                        .criteria
                        .iter()
                        .map(|c| c.criterion.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
        let rating = match &request.rating {
            Some(r) => Some(
                criterion
                    .levels
                    .iter()
                    .find(|l| l.eq_ignore_ascii_case(r.trim()))
                    .cloned()
                    .ok_or_else(|| {
                        ServiceError::Invalid(format!(
                            "'{r}' is not a rating for this criterion; use one of: {}",
                            criterion.levels.join(", ")
                        ))
                    })?,
            ),
            None => None,
        };
        let (rating, feedback) = if request.clear {
            (None, None)
        } else {
            // Keep the other half of an existing edit.
            let existing = self
                .pipeline
                .store
                .overrides(key.assignment_id, student_id)?
                .into_iter()
                .find(|o| o.criterion == request.criterion);
            (
                rating.or_else(|| existing.as_ref().and_then(|o| o.rating.clone())),
                request
                    .feedback
                    .clone()
                    .or_else(|| existing.and_then(|o| o.feedback)),
            )
        };
        // What matches the model's verdict is no edit: restoring one half
        // keeps the other.
        let rating = rating.filter(|r| !r.eq_ignore_ascii_case(&criterion.model_rating));
        let feedback = feedback.filter(|f| {
            f.trim()
                != criterion
                    .model_feedback
                    .as_deref()
                    .unwrap_or_default()
                    .trim()
        });
        self.pipeline.store.set_override(
            key.assignment_id,
            student_id,
            &GradeOverride {
                criterion: request.criterion.clone(),
                rating,
                feedback,
                source: self.pipeline.source,
                updated_at: 0,
            },
        )?;
        // The TA reviews in the app; a change from anywhere else (an agent)
        // is one they have not seen.
        if self.pipeline.source != Source::Gui {
            self.pipeline
                .store
                .set_reviewed(key.assignment_id, student_id, None)?;
        }
        self.grade(key, student_id)
    }

    /// Marks a student's grade as reviewed by the TA (or not). Grading the
    /// student again, or editing the grade outside the app, undoes it.
    pub fn set_reviewed(
        &self,
        key: AssignmentKey,
        student_id: u64,
        reviewed: bool,
    ) -> Result<GradeView> {
        // Only a grade there is can be reviewed.
        self.grade(key, student_id)?;
        self.pipeline.store.set_reviewed(
            key.assignment_id,
            student_id,
            reviewed.then_some(self.pipeline.source),
        )?;
        self.grade(key, student_id)
    }

    // ----- rubrics -----

    pub fn rubric(&self, name: &str) -> Result<RubricView> {
        let path = self.workspace().library_path(LibraryKind::Rubric, name);
        let toml = std::fs::read_to_string(&path)
            .map_err(|_| ServiceError::NotFound(format!("no rubric named '{name}'")))?;
        let rubric: tata_core::rubric::Rubric = toml
            .parse()
            .map_err(|e: tata_core::rubric::RubricError| ServiceError::Invalid(e.to_string()))?;
        Ok(rubric_view(name, toml, &rubric))
    }

    /// Checks rubric TOML and reports every problem (empty when valid).
    pub fn validate_rubric(toml: &str) -> Vec<String> {
        match toml.parse::<tata_core::rubric::Rubric>() {
            Ok(_) => Vec::new(),
            Err(tata_core::rubric::RubricError::Invalid(problems)) => problems,
            Err(e) => vec![e.to_string()],
        }
    }

    // ----- rubrics on Canvas -----

    /// A Canvas rubric another assignment of the course already uses for
    /// this library rubric (so publishing attaches it instead of a copy).
    fn sibling_rubric(&self, assignment: &Assignment, rubric_name: &str) -> Option<u64> {
        let ws = self.workspace();
        let course = ws.course(assignment.course_id).ok()?;
        ws.assignments(&course)
            .ok()?
            .iter()
            .filter(|other| other.id != assignment.id)
            .filter_map(|other| read_json::<tata_canvas::rubric::RubricLink>(&link_path(other)))
            .find(|link| link.library_rubric == rubric_name)
            .map(|link| link.rubric_id)
    }

    /// Who owns the library rubric according to a sibling assignment's link.
    fn sibling_owner(
        &self,
        assignment: &Assignment,
        rubric_name: &str,
    ) -> Option<tata_canvas::rubric::Owner> {
        let ws = self.workspace();
        let course = ws.course(assignment.course_id).ok()?;
        ws.assignments(&course)
            .ok()?
            .iter()
            .filter(|other| other.id != assignment.id)
            .filter_map(|other| read_json::<tata_canvas::rubric::RubricLink>(&link_path(other)))
            .find(|link| link.library_rubric == rubric_name)
            .map(|link| link.owner)
    }

    /// The link between this assignment's rubric and the Canvas one, if any.
    pub fn rubric_link(
        &self,
        key: AssignmentKey,
    ) -> Result<Option<tata_canvas::rubric::RubricLink>> {
        Ok(read_json(&link_path(&self.assignment(key)?)))
    }

    /// What a Canvas rubric is, and what TATA suggests doing with it.
    fn canvas_rubric_info(
        &self,
        assignment: &Assignment,
        local: Option<&str>,
        canvas: &tata_canvas::rubric::CanvasRubric,
    ) -> CanvasRubricInfo {
        let imported = tata_canvas::rubric::to_local(canvas);
        let link: Option<tata_canvas::rubric::RubricLink> = read_json(&link_path(assignment));
        let linked_to = link
            .as_ref()
            .filter(|l| l.rubric_id == canvas.id)
            .map(|l| l.library_rubric.clone());
        // A rubric TATA published itself is already TATA's.
        let published_here =
            read_json::<serde_json::Value>(&assignment.dir.join("canvas").join("publish.json"))
                .and_then(|m| m["rubric_id"].as_u64())
                == Some(canvas.id);
        let suggestion = match local {
            Some(name) if linked_to.as_deref() == Some(name) || published_here => {
                RubricSuggestion::None
            }
            Some(name)
                if self
                    .workspace()
                    .rubric(name)
                    .is_ok_and(|r| match_criteria(&r, canvas).is_some()) =>
            {
                RubricSuggestion::Link
            }
            _ => RubricSuggestion::Import,
        };
        CanvasRubricInfo {
            id: canvas.id,
            title: canvas.title.clone(),
            points: canvas.total(),
            criteria: canvas
                .criteria
                .iter()
                .map(|c| (c.description.clone(), c.points))
                .collect(),
            without_notes: imported.gaps,
            linked_to,
            suggestion,
        }
    }

    /// Reads the rubric attached on Canvas now (and remembers it for the
    /// suggestion shown before the next fetch).
    pub async fn refresh_canvas_rubric(
        &self,
        key: AssignmentKey,
    ) -> Result<Option<CanvasRubricInfo>> {
        let assignment = self.canvas_assignment(key)?;
        let canvas = self.attached_on_canvas(&assignment).await?.0;
        let local = self.workspace().settings(&assignment)?.grading.rubric;
        Ok(canvas.map(|c| self.canvas_rubric_info(&assignment, local.as_deref(), &c)))
    }

    /// The attached rubric and the instructions, read from Canvas; the
    /// rubric is saved for later suggestions.
    async fn attached_on_canvas(
        &self,
        assignment: &Assignment,
    ) -> Result<(Option<tata_canvas::rubric::CanvasRubric>, String)> {
        let details = self
            .canvas()?
            .assignment(assignment.course_id, assignment.id)
            .await?;
        let canvas = tata_canvas::rubric::CanvasRubric::attached(&details);
        tata_canvas::fetch::save_attached_rubric(&assignment.dir, canvas.as_ref())
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        let instructions =
            tata_convert::html::to_markdown(details.description.as_deref().unwrap_or_default());
        Ok((canvas, instructions))
    }

    /// Grades this assignment with the rubric attached on Canvas: it becomes
    /// a library rubric (criteria, levels, and points as on Canvas), the
    /// assignment's model writes the notes Canvas leaves out, and the two are
    /// linked so publishing posts to exactly those criteria and ratings.
    pub async fn import_canvas_rubric(
        &self,
        key: AssignmentKey,
        options: &ImportRubricOptions,
    ) -> Result<RubricImport> {
        let assignment = self.canvas_assignment(key)?;
        // Importing what is already linked updates it, keeping the notes.
        if options.save_as.is_none()
            && let Some(link) =
                read_json::<tata_canvas::rubric::RubricLink>(&link_path(&assignment))
            && self.workspace().rubric(&link.library_rubric).is_ok()
            && self.grading_setup(key)?.rubric.as_deref() == Some(link.library_rubric.as_str())
        {
            return self.pull_canvas_rubric(key, options.no_fill).await;
        }
        let (canvas, instructions) = self.attached_on_canvas(&assignment).await?;
        let canvas = canvas.ok_or_else(|| {
            ServiceError::NotFound("this assignment has no rubric on Canvas".into())
        })?;
        let imported = tata_canvas::rubric::to_local(&canvas);
        let (rubric, filled, fill_error) = if options.no_fill {
            (imported.rubric, Vec::new(), None)
        } else {
            self.fill_with_model(key, &instructions, imported.rubric, &imported.gaps)
                .await?
        };
        let without_notes: Vec<String> = imported
            .gaps
            .iter()
            .filter(|g| !filled.contains(g))
            .cloned()
            .collect();
        let toml = rubric.to_toml();
        let name = match &options.save_as {
            Some(name) => {
                check_library_name(name)?;
                name.clone()
            }
            None => self.free_rubric_name(&canvas.title, &toml)?,
        };
        let view = self.save_rubric(&name, &toml)?;
        self.set_grading_setup(
            key,
            &SettingsPatch {
                rubric: Some(name.clone()),
                ..SettingsPatch::default()
            },
        )?;
        write_link(
            &assignment,
            &tata_canvas::rubric::RubricLink {
                rubric_id: canvas.id,
                library_rubric: name.clone(),
                owner: tata_canvas::rubric::Owner::Canvas,
                criteria: imported.criteria,
                synced: canvas,
                synced_at: now_secs(),
            },
        )?;
        let mut notes = imported.notes;
        if !without_notes.is_empty() {
            notes.push(match (&fill_error, options.no_fill) {
                (Some(e), _) => {
                    format!("the model could not write notes ({e}); try filling them again later")
                }
                (None, true) => "notes were left for you to write".to_owned(),
                (None, false) => {
                    "choose a model for this assignment, then fill the missing notes".to_owned()
                }
            });
        }
        Ok(RubricImport {
            saved_as: name,
            rubric: view,
            filled,
            without_notes,
            notes,
        })
    }

    /// The linked rubric's criteria as Canvas should hold them: from the
    /// local rubric, at the scale of the last sync, with Canvas ids and (unless
    /// descriptions are shared) Canvas's own texts.
    fn desired_on_canvas(
        &self,
        assignment: &Assignment,
        link: &tata_canvas::rubric::RubricLink,
        current: &tata_canvas::models::Rubric,
    ) -> Result<(Vec<tata_canvas::models::RubricCriterion>, bool, Vec<String>)> {
        let settings = self.workspace().settings(assignment)?;
        let share = settings.publish.sync_descriptions;
        let coding = settings.publish.labels.coding(&settings.grading.prompts);
        let rubric = self.workspace().rubric(&link.library_rubric)?;
        // An imported rubric's points are Canvas's points; one TATA made was
        // published at the scale it was synced at (the assignment's points).
        let synced_total = link.synced.total();
        let total = match link.owner {
            tata_canvas::rubric::Owner::Tata if synced_total > 0.0 => synced_total,
            _ => rubric.max_points(),
        };
        let public =
            tata_canvas::publish::build_criteria(&rubric, total, coding).map_err(publish_error)?;
        let mut notes = Vec::new();
        let criteria = tata_canvas::publish::canvas_criteria(
            &public,
            Some(current),
            Some(link),
            share,
            &mut notes,
        );
        Ok((criteria, share, notes))
    }

    /// Compares the linked rubric with Canvas and with the last sync.
    pub async fn rubric_sync(&self, key: AssignmentKey) -> Result<RubricSync> {
        let assignment = self.canvas_assignment(key)?;
        let link: Option<tata_canvas::rubric::RubricLink> = read_json(&link_path(&assignment));
        let share = self
            .workspace()
            .settings(&assignment)?
            .publish
            .sync_descriptions;
        let Some(link) = link else {
            return Ok(RubricSync {
                state: SyncState::NotLinked,
                library_rubric: None,
                canvas_rubric: None,
                owner: None,
                canvas_changes: Vec::new(),
                local_changes: Vec::new(),
                shares_descriptions: share,
                also_used_by: Vec::new(),
            });
        };
        // Same evidence as a push: the rubric itself, not the assignment's
        // rubric_settings, which can outlive a deleted rubric.
        let (current, gone) = self.current_or_last(key, &assignment, &link).await?;
        let base = &link.synced.criteria;
        let mut canvas_changes: Vec<RubricChange> = if gone {
            Vec::new()
        } else {
            tata_canvas::rubric::changes(base, &current.data, true)
                .into_iter()
                .map(change_view)
                .collect()
        };
        let base_rubric = tata_canvas::models::Rubric {
            id: link.rubric_id,
            title: link.synced.title.clone(),
            data: base.clone(),
        };
        let (desired, _, _) = self.desired_on_canvas(&assignment, &link, &base_rubric)?;
        let local_changes: Vec<RubricChange> = tata_canvas::rubric::changes(base, &desired, share)
            .into_iter()
            .map(change_view)
            .collect();
        if !gone && current.id != link.rubric_id && canvas_changes.is_empty() {
            canvas_changes.push(RubricChange {
                criterion: String::new(),
                what: format!(
                    "Canvas now attaches rubric {} (a copy of {}, same criteria)",
                    current.id, link.rubric_id
                ),
                structural: false,
            });
        }
        let state = if gone {
            // The rubric is gone from Canvas: nothing to pull, but the local
            // rubric remains and a push makes a new one.
            SyncState::NotLinked
        } else {
            match (canvas_changes.is_empty(), local_changes.is_empty()) {
                (true, true) => SyncState::InSync,
                (false, true) => SyncState::CanvasChanged,
                (true, false) => SyncState::LocalChanged,
                (false, false) => SyncState::BothChanged,
            }
        };
        Ok(RubricSync {
            state,
            also_used_by: self.rubric_users_besides(&assignment, &link.library_rubric)?,
            library_rubric: Some(link.library_rubric.clone()),
            canvas_rubric: (!gone).then_some(current.id),
            owner: Some(
                match link.owner {
                    tata_canvas::rubric::Owner::Canvas => "canvas",
                    tata_canvas::rubric::Owner::Tata => "tata",
                }
                .to_owned(),
            ),
            canvas_changes,
            local_changes,
            shares_descriptions: share,
        })
    }

    /// Applies criterion renames to every other link to `rubric`.
    fn rename_linked_slugs(
        &self,
        assignment: &Assignment,
        rubric: &str,
        renamed: &HashMap<String, String>,
    ) -> Result<()> {
        if renamed.is_empty() {
            return Ok(());
        }
        let ws = self.workspace();
        for course in ws.courses()? {
            for other in ws.assignments(&course)? {
                if (other.course_id, other.id) == (assignment.course_id, assignment.id) {
                    continue;
                }
                let Some(mut link) =
                    read_json::<tata_canvas::rubric::RubricLink>(&link_path(&other))
                        .filter(|l| l.library_rubric == rubric)
                else {
                    continue;
                };
                for c in &mut link.criteria {
                    if let Some(new) = renamed.get(&c.slug) {
                        c.slug.clone_from(new);
                    }
                }
                write_link(&other, &link)?;
            }
        }
        Ok(())
    }

    /// Assignment names other than `assignment` that grade with `rubric`.
    fn rubric_users_besides(&self, assignment: &Assignment, rubric: &str) -> Result<Vec<String>> {
        let ws = self.workspace();
        let mut users = Vec::new();
        for course in ws.courses()? {
            for other in ws.assignments(&course)? {
                if (other.course_id, other.id) != (assignment.course_id, assignment.id)
                    && ws.settings(&other)?.grading.rubric.as_deref() == Some(rubric)
                {
                    users.push(other.name);
                }
            }
        }
        Ok(users)
    }

    /// Updates the linked library rubric from Canvas: criteria, labels, and
    /// points follow Canvas; notes written here are kept; criteria new on
    /// Canvas get notes from the model unless `no_fill`.
    pub async fn pull_canvas_rubric(
        &self,
        key: AssignmentKey,
        no_fill: bool,
    ) -> Result<RubricImport> {
        let assignment = self.canvas_assignment(key)?;
        let link: tata_canvas::rubric::RubricLink =
            read_json(&link_path(&assignment)).ok_or_else(|| {
                ServiceError::Invalid(
                    "this assignment's rubric is not linked to Canvas; import it first".into(),
                )
            })?;
        let (canvas, instructions) = self.attached_on_canvas(&assignment).await?;
        let canvas = canvas.ok_or_else(|| {
            ServiceError::NotFound("this assignment has no rubric on Canvas".into())
        })?;
        let mut imported = tata_canvas::rubric::to_local(&canvas);
        if let Ok(old) = self.workspace().rubric(&link.library_rubric) {
            keep_local_notes(&mut imported, &link, &old);
        }
        let gaps: Vec<String> = imported
            .rubric
            .criteria
            .iter()
            .filter(|c| c.desc.trim().is_empty() && c.levels.iter().all(|l| l.guidance.is_empty()))
            .map(|c| c.name.clone())
            .collect();
        let mut notes = imported.notes;
        let (rubric, filled, error) = if no_fill {
            (imported.rubric, Vec::new(), None)
        } else {
            self.fill_with_model(key, &instructions, imported.rubric, &gaps)
                .await?
        };
        if let Some(e) = error {
            notes.push(format!(
                "the model could not write notes ({e}); try filling them again later"
            ));
        }
        let view = self.save_rubric(&link.library_rubric, &rubric.to_toml())?;
        // Renamed criteria have new ids here; other assignments linked to the
        // same library rubric follow, so their links keep pointing at Canvas.
        let renamed: HashMap<String, String> = link
            .criteria
            .iter()
            .filter_map(|old| {
                imported
                    .criteria
                    .iter()
                    .find(|new| new.canvas_id == old.canvas_id && new.slug != old.slug)
                    .map(|new| (old.slug.clone(), new.slug.clone()))
            })
            .collect();
        self.rename_linked_slugs(&assignment, &link.library_rubric, &renamed)?;
        let others = self.rubric_users_besides(&assignment, &link.library_rubric)?;
        if !others.is_empty() {
            notes.push(format!("also changed for {}", others.join(", ")));
        }
        write_link(
            &assignment,
            &tata_canvas::rubric::RubricLink {
                rubric_id: canvas.id,
                library_rubric: link.library_rubric.clone(),
                owner: link.owner,
                criteria: imported.criteria,
                synced: canvas,
                synced_at: now_secs(),
            },
        )?;
        Ok(RubricImport {
            saved_as: link.library_rubric,
            rubric: view,
            without_notes: gaps.into_iter().filter(|g| !filled.contains(g)).collect(),
            filled,
            notes,
        })
    }

    /// Records the rubric a push left attached, as the new sync point.
    async fn relink_after_push(
        &self,
        assignment: &Assignment,
        link: &tata_canvas::rubric::RubricLink,
        used: &tata_canvas::models::Rubric,
    ) -> Result<()> {
        let criteria = used
            .data
            .iter()
            .zip(&link_slugs(&self.workspace().rubric(&link.library_rubric)?))
            .map(|(canvas, slug)| tata_canvas::rubric::LinkedCriterion {
                slug: slug.clone(),
                canvas_id: canvas.id.clone(),
            })
            .collect();
        let synced = tata_canvas::rubric::CanvasRubric::from_rubric(used);
        tata_canvas::fetch::save_attached_rubric(&assignment.dir, Some(&synced))
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        write_link(
            assignment,
            &tata_canvas::rubric::RubricLink {
                rubric_id: used.id,
                library_rubric: link.library_rubric.clone(),
                owner: link.owner,
                criteria,
                synced,
                synced_at: now_secs(),
            },
        )
    }

    /// Has the assignment's model write notes for `gaps`; a model failure is
    /// returned as text, keeping the rubric as it was.
    async fn fill_with_model(
        &self,
        key: AssignmentKey,
        instructions: &str,
        rubric: tata_core::rubric::Rubric,
        gaps: &[String],
    ) -> Result<(tata_core::rubric::Rubric, Vec<String>, Option<String>)> {
        let Some(name) = self
            .grading_setup(key)?
            .provider
            .filter(|_| !gaps.is_empty())
        else {
            return Ok((rubric, Vec::new(), None));
        };
        let provider = self.workspace().provider(&name)?;
        let api_key = self.pipeline.secrets.provider_key(&provider);
        Ok(
            match tata_llm::rubric_gen::fill_gaps(
                &provider,
                api_key,
                instructions,
                rubric.clone(),
                gaps,
            )
            .await
            {
                Ok((with_notes, names)) => (with_notes, names, None),
                Err(e) => (rubric, Vec::new(), Some(e.to_string())),
            },
        )
    }

    /// The rubric attached on Canvas now, and whether it is gone (deleted
    /// there); the last sync stands in for it so a push can make it again.
    async fn current_or_last(
        &self,
        key: AssignmentKey,
        assignment: &Assignment,
        link: &tata_canvas::rubric::RubricLink,
    ) -> Result<(tata_canvas::models::Rubric, bool)> {
        let attached = self.attached_on_canvas(assignment).await?.0;
        let current = match attached.map(|a| a.id) {
            Some(id) => match self.canvas()?.rubric(key.course_id, id).await {
                Ok(rubric) => Some(rubric),
                Err(tata_canvas::CanvasError::NotFound(_)) => None,
                Err(e) => return Err(e.into()),
            },
            None => None,
        };
        let gone = current.is_none();
        Ok((
            current.unwrap_or_else(|| tata_canvas::models::Rubric {
                id: link.rubric_id,
                title: link.synced.title.clone(),
                data: link.synced.criteria.clone(),
            }),
            gone,
        ))
    }

    /// Sends the local rubric's changes to the linked Canvas rubric. Wording
    /// is changed in place (Canvas copies a rubric other assignments share);
    /// changes to points, levels, or criteria make a new rubric for this
    /// assignment, so grades already given on the old one stay as they are.
    /// Descriptions are sent only with `publish.sync_descriptions`. Without
    /// `confirm`, returns what would change and sends nothing.
    pub async fn push_rubric(&self, key: AssignmentKey, confirm: bool) -> Result<RubricPush> {
        let assignment = self.canvas_assignment(key)?;
        let link: tata_canvas::rubric::RubricLink =
            read_json(&link_path(&assignment)).ok_or_else(|| {
                ServiceError::Invalid(
                    "this assignment's rubric is not linked to Canvas; publish or import first"
                        .into(),
                )
            })?;
        let client = self.canvas()?;
        let (current, gone) = self.current_or_last(key, &assignment, &link).await?;
        let (desired, share, mut notes) = self.desired_on_canvas(&assignment, &link, &current)?;
        let mut changes: Vec<RubricChange> =
            tata_canvas::rubric::changes(&current.data, &desired, share)
                .into_iter()
                .map(change_view)
                .collect();
        if gone {
            changes.push(RubricChange {
                criterion: String::new(),
                what: "the rubric is gone from Canvas; sending mine makes a new one".to_owned(),
                structural: true,
            });
        }
        let structural = changes.iter().any(|c| c.structural);
        if !confirm {
            return Ok(RubricPush {
                canvas_rubric: current.id,
                created: structural,
                changes,
                notes,
            });
        }
        if changes.is_empty() {
            // Nothing to send, but the two agree: that is the new sync point.
            self.relink_after_push(&assignment, &link, &current).await?;
            return Ok(RubricPush {
                canvas_rubric: current.id,
                created: false,
                changes,
                notes: vec!["Canvas already has this rubric".to_owned()],
            });
        }
        let points_before = client
            .assignment(key.course_id, key.assignment_id)
            .await?
            .points_possible;
        let title = if current.title.is_empty() {
            assignment.name.clone()
        } else {
            current.title.clone()
        };
        let used = if structural {
            let form =
                tata_canvas::publish::rubric_form(&without_ids(&desired), assignment.id, &title);
            if !gone {
                notes.push(
                    "grades already on Canvas stay with the old rubric; publish again to post \
                     them on this one"
                        .to_owned(),
                );
            }
            client.create_rubric(key.course_id, &form).await?
        } else {
            let form = tata_canvas::publish::rubric_form(&desired, assignment.id, &title);
            client
                .update_rubric(key.course_id, current.id, &form)
                .await?
        };
        // Canvas can change the assignment's points along with its rubric,
        // even when asked not to; the grading scale is not ours to change.
        let points_after = client
            .assignment(key.course_id, key.assignment_id)
            .await?
            .points_possible;
        if let Some(before) = points_before
            && points_after.is_none_or(|after| (after - before).abs() > 1e-9)
        {
            client
                .set_points_possible(key.course_id, key.assignment_id, before)
                .await?;
            notes.push(format!(
                "Canvas changed the assignment's points with the rubric; they were set back to {}",
                tata_core::rubric::fmt_pts(before)
            ));
        }
        if used.id != current.id && !structural {
            notes.push(format!(
                "other assignments share rubric {}, so Canvas made a copy for this one",
                current.id
            ));
        }
        // Record what Canvas holds first: if its normalisation makes the
        // readback differ, the next sync compares against Canvas and can pull,
        // instead of failing against the same stale sync point forever.
        self.relink_after_push(&assignment, &link, &used).await?;
        // Canvas may silently drop or rewrite fields; read back what it saved.
        verify_push(&client, key.course_id, &used, &desired, share).await?;
        Ok(RubricPush {
            canvas_rubric: used.id,
            created: structural,
            changes,
            notes,
        })
    }

    /// Has the assignment's model write the notes missing from its rubric
    /// (criteria with no description and no level guidance).
    pub async fn fill_rubric_notes(&self, key: AssignmentKey) -> Result<RubricImport> {
        let setup = self.grading_setup(key)?;
        let name = setup.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let provider_name = setup.provider.ok_or_else(|| {
            ServiceError::Invalid("choose a model for this assignment first".into())
        })?;
        let rubric = self.workspace().rubric(&name)?;
        let gaps: Vec<String> = rubric
            .criteria
            .iter()
            .filter(|c| {
                c.desc.trim().is_empty() && c.levels().iter().all(|l| l.guidance.is_empty())
            })
            .map(|c| c.name.clone())
            .collect();
        let assignment = self.canvas_assignment(key)?;
        let instructions =
            std::fs::read_to_string(assignment.dir.join(tata_canvas::fetch::DESCRIPTION_FILE))
                .map(|html| tata_convert::html::to_markdown(&html))
                .map_err(|_| {
                    ServiceError::Invalid("no assignment instructions yet; run fetch first".into())
                })?;
        let provider = self.workspace().provider(&provider_name)?;
        let api_key = self.pipeline.secrets.provider_key(&provider);
        let (rubric, filled) =
            tata_llm::rubric_gen::fill_gaps(&provider, api_key, &instructions, rubric, &gaps)
                .await
                .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        let view = self.save_rubric(&name, &rubric.to_toml())?;
        let without_notes = gaps.into_iter().filter(|g| !filled.contains(g)).collect();
        Ok(RubricImport {
            saved_as: name,
            rubric: view,
            filled,
            without_notes,
            notes: Vec::new(),
        })
    }

    /// Links the assignment's rubric to the Canvas one when they already
    /// match (same criteria and points), so publishing reuses it by id.
    pub async fn link_canvas_rubric(&self, key: AssignmentKey) -> Result<CanvasRubricInfo> {
        let assignment = self.canvas_assignment(key)?;
        let canvas = self
            .attached_on_canvas(&assignment)
            .await?
            .0
            .ok_or_else(|| {
                ServiceError::NotFound("this assignment has no rubric on Canvas".into())
            })?;
        let name = self.grading_setup(key)?.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let rubric = self.workspace().rubric(&name)?;
        let criteria = match_criteria(&rubric, &canvas).ok_or_else(|| {
            ServiceError::Invalid(format!(
                "'{name}' does not match the rubric on Canvas (criteria or points differ); import \
                 the Canvas rubric instead"
            ))
        })?;
        write_link(
            &assignment,
            &tata_canvas::rubric::RubricLink {
                rubric_id: canvas.id,
                library_rubric: name.clone(),
                owner: tata_canvas::rubric::Owner::Tata,
                criteria,
                synced: canvas.clone(),
                synced_at: now_secs(),
            },
        )?;
        Ok(self.canvas_rubric_info(&assignment, Some(&name), &canvas))
    }

    /// A library name for an imported rubric: the Canvas title, or the same
    /// name when that rubric is already there word for word.
    fn free_rubric_name(&self, title: &str, toml: &str) -> Result<String> {
        let cleaned: String = title
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_ ".contains(c) {
                    c
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let base = if cleaned.is_empty() {
            "canvas rubric".to_owned()
        } else {
            cleaned
        };
        let ws = self.workspace();
        let names = ws.library_names(LibraryKind::Rubric)?;
        for n in 1.. {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base} {n}")
            };
            if !names.contains(&name) {
                return Ok(name);
            }
            let same = ws
                .rubric(&name)
                .is_ok_and(|existing| existing.to_toml() == toml);
            if same {
                return Ok(name);
            }
        }
        unreachable!("an unused name always exists")
    }

    /// Saves a rubric to the library after validating it.
    pub fn save_rubric(&self, name: &str, toml: &str) -> Result<RubricView> {
        check_library_name(name)?;
        let problems = Self::validate_rubric(toml);
        if !problems.is_empty() {
            return Err(ServiceError::Invalid(format!(
                "rubric has problems: {}",
                problems.join("; ")
            )));
        }
        let path = self.workspace().library_path(LibraryKind::Rubric, name);
        let mut file = TomlFile::open(&path)?;
        file.replace_all(toml)?;
        file.save()?;
        self.rubric(name)
    }

    // ----- similarity -----

    fn similarity_inputs(
        &self,
        assignment: &Assignment,
    ) -> Result<(tata_plagiarism::Boilerplate, Vec<(u64, String)>)> {
        let settings = self.workspace().settings(assignment)?;
        let mut boiler_sources = Vec::new();
        let description = assignment.dir.join(tata_canvas::fetch::DESCRIPTION_FILE);
        if let Ok(html) = std::fs::read_to_string(&description) {
            boiler_sources.push(tata_convert::html::to_markdown(&html));
        }
        if let Some(rel) = &settings.plagiarism.template_file {
            let converted = tata_convert::convert_file(
                &assignment.dir.join(rel),
                tata_convert::Options::default(),
            )
            .map_err(|e| ServiceError::Invalid(format!("starter code {rel}: {e}")))?;
            boiler_sources.push(converted.markdown);
        }
        let boilerplate =
            tata_plagiarism::Boilerplate::from_markdown(boiler_sources.iter().map(String::as_str));
        let mut docs = Vec::new();
        for entry in std::fs::read_dir(assignment.processed_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|_| path.extension().is_some_and(|e| e == "md"))
            else {
                continue;
            };
            if let Ok(text) = std::fs::read_to_string(&path) {
                // What a discussion reply quotes is someone else's words.
                docs.push((id, tata_core::discussion::strip_context(&text)));
            }
        }
        docs.sort_by_key(|(id, _)| *id);
        Ok((boilerplate, docs))
    }

    /// Compares every pair of converted submissions, stores the results, and
    /// returns the pairs above the assignment's threshold.
    pub fn check_similarity(&self, key: AssignmentKey) -> Result<SimilarityReport> {
        let assignment = self.assignment(key)?;
        let (boilerplate, sources) = self.similarity_inputs(&assignment)?;
        if sources.len() < 2 {
            return Err(ServiceError::Invalid(
                "fewer than two converted submissions; run fetch and convert first".into(),
            ));
        }
        let mut docs: Vec<(u64, tata_plagiarism::Document)> = sources
            .iter()
            .map(|(id, text)| (*id, tata_plagiarism::Document::new(text, &boilerplate)))
            .collect();
        tata_plagiarism::drop_common(&mut docs);
        let pairs: Vec<tata_core::store::SimilarityPair> = tata_plagiarism::compare_all(&docs)
            .into_iter()
            // Every pair is kept: course-level statistics need the whole distribution.
            .map(|p| tata_core::store::SimilarityPair {
                student_a: p.a,
                student_b: p.b,
                score: p.score(),
                code: p.code.map(|c| (c.a, c.b)),
                text: p.text.map(|t| (t.a, t.b)),
            })
            .collect();
        self.pipeline
            .store
            .save_similarity(assignment.id, docs.len(), &pairs)?;
        self.similarity(key, None)
    }

    /// Stored similarity results at or above `min_percent` (default: the
    /// assignment's display threshold).
    pub fn similarity(
        &self,
        key: AssignmentKey,
        min_percent: Option<f64>,
    ) -> Result<SimilarityReport> {
        let assignment = self.assignment(key)?;
        let threshold = match min_percent {
            Some(p) => p,
            None => {
                self.workspace()
                    .settings(&assignment)?
                    .plagiarism
                    .display_threshold
                    * 100.0
            }
        };
        let (computed_at, stored) = self
            .pipeline
            .store
            .similarity(assignment.id, threshold / 100.0)?;
        let pct = |p: Option<(f64, f64)>| p.map(|(a, b)| (a * 100.0, b * 100.0));
        let pairs = stored
            .into_iter()
            .map(|p| SimilarPair {
                name_a: self.student_name(assignment.course_id, p.student_a),
                name_b: self.student_name(assignment.course_id, p.student_b),
                student_a: p.student_a,
                student_b: p.student_b,
                score: p.score * 100.0,
                code: pct(p.code),
                text: pct(p.text),
            })
            .collect();
        let template = self
            .workspace()
            .settings(&assignment)?
            .plagiarism
            .template_file
            .map(|rel| {
                Path::new(&rel)
                    .file_name()
                    .map_or_else(|| rel.clone(), |n| n.to_string_lossy().into_owned())
            });
        Ok(SimilarityReport {
            key,
            computed_at,
            threshold,
            template,
            pairs,
        })
    }

    /// Sets the starter template whose contents never count as copying (any
    /// file TATA can convert: a notebook, a script, a Word or PDF handout…),
    /// or with `None` removes it. The file is checked by converting it, then
    /// copied into the assignment's `template/` folder. Stored results are
    /// recomputed so they reflect the change.
    pub fn set_similarity_template(
        &self,
        key: AssignmentKey,
        source: Option<&Path>,
    ) -> Result<SimilarityReport> {
        const DIR: &str = "template";
        let assignment = self.assignment(key)?;
        let folder = assignment.dir.join(DIR);
        let mut file = TomlFile::open(assignment.config_path())?;
        if let Some(source) = source {
            let name = source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or_else(|| ServiceError::Invalid("the template needs a file name".into()))?;
            let converted = tata_convert::convert_file(source, tata_convert::Options::default())
                .map_err(|e| ServiceError::Invalid(format!("{name}: {e}")))?;
            if converted.markdown.trim().is_empty() {
                return Err(ServiceError::Invalid(format!(
                    "{name} has no text TATA can compare"
                )));
            }
            // One template at a time: replace the previous copy.
            if folder.exists() {
                std::fs::remove_dir_all(&folder)?;
            }
            std::fs::create_dir_all(&folder)?;
            std::fs::copy(source, folder.join(&name))?;
            file.set("plagiarism", "template_file", format!("{DIR}/{name}"))?;
        } else {
            file.remove("plagiarism", "template_file");
            if folder.exists() {
                std::fs::remove_dir_all(&folder)?;
            }
        }
        file.save()?;
        let (computed, _) = self.pipeline.store.similarity(assignment.id, 1.0)?;
        if computed.is_some() {
            return self.check_similarity(key);
        }
        self.similarity(key, None)
    }

    /// Stored similarity of every checked assignment in a course, with the
    /// course's aggregate settings.
    fn course_similarity_inputs(&self, course_id: u64) -> Result<CourseInputs> {
        let mut unchecked = Vec::new();
        let ws = self.workspace();
        let course = ws.course(course_id)?;
        let mut inputs = Vec::new();
        let mut included = Vec::new();
        let mut settings = None;
        for assignment in ws.assignments(&course)? {
            let (computed, stored) = self.pipeline.store.similarity(assignment.id, 0.0)?;
            if computed.is_none() {
                unchecked.push(UncheckedAssignment {
                    key: AssignmentKey {
                        course_id,
                        assignment_id: assignment.id,
                    },
                    name: assignment.name,
                    reason: "not checked yet".into(),
                });
                continue;
            }
            settings.get_or_insert(ws.settings(&assignment)?.plagiarism);
            inputs.push(tata_plagiarism::aggregate::AssignmentPairs {
                assignment: assignment.id,
                pairs: stored
                    .iter()
                    .map(|p| (p.student_a, p.student_b, p.score))
                    .collect(),
            });
            included.push(AssignmentInfo {
                key: AssignmentKey {
                    course_id,
                    assignment_id: assignment.id,
                },
                source: WorkSource::of(&assignment),
                name: assignment.name,
            });
        }
        let p = settings.unwrap_or_default();
        let cfg = tata_plagiarism::aggregate::Config {
            score_floor: p.score_floor,
            score_cap: p.score_cap,
            pairwise_alpha: p.pairwise_alpha,
            individual_alpha: p.individual_alpha,
        };
        Ok((inputs, included, unchecked, cfg))
    }

    /// Pairs and students whose overlap is unusual again and again across
    /// the course's checked assignments.
    pub fn course_similarity(&self, course_id: u64) -> Result<CourseSimilarity> {
        const SHOWN: usize = 20;
        let (inputs, included, unchecked, cfg) = self.course_similarity_inputs(course_id)?;
        let (pairs, students) = tata_plagiarism::aggregate::aggregate(&inputs, &cfg);
        let assignment_name = |id: u64| {
            included
                .iter()
                .find(|a| a.key.assignment_id == id)
                .map_or_else(|| id.to_string(), |a| a.name.clone())
        };
        let name = |id| self.student_name(course_id, id);
        let keep = |flagged: bool, index: usize| flagged || index < SHOWN;
        let pairs = pairs
            .into_iter()
            .enumerate()
            .filter(|(i, p)| keep(p.flagged, *i))
            .map(|(_, p)| RepeatPair {
                name_a: name(p.a),
                name_b: name(p.b),
                student_a: p.a,
                student_b: p.b,
                combined_z: p.combined_z,
                p_value: p.p_value,
                flagged: p.flagged,
                evidence: p
                    .assignments
                    .iter()
                    .map(|e| RepeatEvidence {
                        assignment_id: e.assignment,
                        assignment: assignment_name(e.assignment),
                        similarity: e.similarity * 100.0,
                        z: e.z,
                    })
                    .collect(),
            })
            .collect();
        let students = students
            .into_iter()
            .enumerate()
            .filter(|(i, s)| keep(s.flagged, *i))
            .map(|(_, s)| RepeatStudent {
                name: name(s.student),
                student_id: s.student,
                combined_z: s.combined_z,
                p_value: s.p_value,
                flagged: s.flagged,
                evidence: s
                    .assignments
                    .iter()
                    .map(|e| RepeatEvidence {
                        assignment_id: e.assignment,
                        assignment: format!(
                            "{} (with {})",
                            assignment_name(e.assignment),
                            e.with
                                .iter()
                                .map(|w| name(*w))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        similarity: e.best * 100.0,
                        z: e.z,
                    })
                    .collect(),
            })
            .collect();
        Ok(CourseSimilarity {
            course_id,
            assignments: included,
            pairs,
            students,
            unchecked,
        })
    }

    /// Checks similarity on every assignment of a course, then returns the
    /// course-wide view. Assignments that cannot be checked (fewer than two
    /// converted submissions) are listed with the reason.
    pub fn check_course_similarity(&self, course_id: u64) -> Result<CourseSimilarity> {
        let ws = self.workspace();
        let course = ws.course(course_id)?;
        let mut failed = Vec::new();
        for assignment in ws.assignments(&course)? {
            let key = AssignmentKey {
                course_id,
                assignment_id: assignment.id,
            };
            if let Err(e) = self.check_similarity(key) {
                failed.push(UncheckedAssignment {
                    key,
                    name: assignment.name,
                    reason: e.to_string(),
                });
            }
        }
        let mut report = self.course_similarity(course_id)?;
        // Why checking failed says more than "not checked yet".
        for u in &mut report.unchecked {
            if let Some(f) = failed.iter().find(|f| f.key == u.key) {
                u.reason.clone_from(&f.reason);
            }
        }
        Ok(report)
    }

    /// Two submissions side by side with their shared passages marked.
    pub fn compare_pair(
        &self,
        key: AssignmentKey,
        student_a: u64,
        student_b: u64,
    ) -> Result<PairComparison> {
        let assignment = self.assignment(key)?;
        let (boilerplate, sources) = self.similarity_inputs(&assignment)?;
        let find = |id: u64| {
            sources
                .iter()
                .find(|(s, _)| *s == id)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| {
                    ServiceError::NotFound(format!("student {id} has no converted submission"))
                })
        };
        let (text_a, text_b) = (find(student_a)?, find(student_b)?);
        // Same treatment as check_similarity, so the numbers agree.
        let mut docs: Vec<(u64, tata_plagiarism::Document)> = sources
            .iter()
            .map(|(id, text)| (*id, tata_plagiarism::Document::new(text, &boilerplate)))
            .collect();
        tata_plagiarism::drop_common(&mut docs);
        let doc = |id: u64| {
            docs.iter()
                .find(|(s, _)| *s == id)
                .map(|(_, d)| d)
                .ok_or_else(|| {
                    ServiceError::NotFound(format!("student {id} has no converted submission"))
                })
        };
        let (doc_a, doc_b) = (doc(student_a)?, doc(student_b)?);
        let score = tata_plagiarism::compare(student_a, doc_a, student_b, doc_b).score() * 100.0;
        let (spans_a, spans_b) = tata_plagiarism::matched_spans(doc_a, doc_b);
        let side = |id, markdown, spans: Vec<std::ops::Range<usize>>| CompareSide {
            student_id: id,
            name: self.student_name(assignment.course_id, id),
            markdown,
            matches: spans.into_iter().map(|r| (r.start, r.end)).collect(),
        };
        Ok(PairComparison {
            score,
            a: side(student_a, text_a, spans_a),
            b: side(student_b, text_b, spans_b),
        })
    }

    // ----- analysis -----

    /// Class statistics and per-criterion breakdown for an assignment.
    pub fn analysis(&self, key: AssignmentKey) -> Result<Analysis> {
        let assignment = self.assignment(key)?;
        let rubric_name = self.grading_setup(key)?.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let rubric = self.workspace().rubric(&rubric_name)?;
        let store = &self.pipeline.store;
        let mut reports = Vec::new();
        let mut edited = 0;
        for (student, record) in tata_pipeline::load_grades(&self.pipeline, assignment.id)? {
            if let Ok(scored) = tata_pipeline::score_student(
                store,
                &rubric,
                assignment.id,
                student,
                &record.response,
            )? {
                edited += usize::from(!scored.overridden.is_empty());
                reports.push(scored.report);
            }
        }
        if reports.is_empty() {
            return Err(ServiceError::Invalid("nothing is graded yet".into()));
        }
        let mut totals: Vec<f64> = reports.iter().map(|r| r.total).collect();
        totals.sort_by(f64::total_cmp);
        #[allow(clippy::cast_precision_loss)]
        let n = totals.len() as f64;
        let mean = totals.iter().sum::<f64>() / n;
        let median = if totals.len() % 2 == 1 {
            totals[totals.len() / 2]
        } else {
            f64::midpoint(totals[totals.len() / 2 - 1], totals[totals.len() / 2])
        };
        // Sample standard deviation, as Python's statistics.stdev.
        let stdev = if totals.len() > 1 {
            (totals.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
        } else {
            0.0
        };
        let max_points = rubric.max_points();
        let bands = grade_bands(&totals, max_points);
        let criteria = criterion_analysis(&rubric, &reports);
        Ok(Analysis {
            key,
            computed_at: now_secs(),
            graded: totals.len(),
            max_points,
            mean,
            median,
            stdev,
            lowest: totals[0],
            highest: totals[totals.len() - 1],
            bands,
            criteria,
            edited,
        })
    }

    /// Computes the analysis and writes `logs/meta_analysis.{json,md}`.
    pub fn write_analysis(&self, key: AssignmentKey) -> Result<Analysis> {
        let analysis = self.analysis(key)?;
        let dir = self.assignment(key)?.dir.join("logs");
        std::fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(&analysis)
            .map_err(|e| ServiceError::Invalid(format!("cannot encode the analysis: {e}")))?;
        std::fs::write(dir.join("meta_analysis.json"), json + "\n")?;
        std::fs::write(dir.join("meta_analysis.md"), analysis_text(&analysis))?;
        Ok(analysis)
    }

    /// Writes one JSON file per graded student into `export/`, plus
    /// `grades.csv` for a spreadsheet and a manifest. Reuses
    /// [`Service::grade`], so overrides apply as they do in the app.
    pub fn export_grades(&self, key: AssignmentKey) -> Result<ExportManifest> {
        let assignment = self.assignment(key)?;
        let rubric = self.grading_setup(key)?.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let dir = assignment.dir.join("export");
        std::fs::create_dir_all(&dir)?;
        let parsed = self.workspace().rubric(&rubric)?;
        let reviewed = self.pipeline.store.reviewed(assignment.id)?;
        let mut students = 0;
        let mut skipped = 0;
        let mut written = Vec::new();
        let mut grades = Vec::new();
        for (student_id, record) in tata_pipeline::load_grades(&self.pipeline, assignment.id)? {
            let grade = match self.grade_view(&assignment, &parsed, student_id, &record, &reviewed)
            {
                Ok(grade) => grade,
                // A grade that no longer fits the rubric is not effective.
                Err(ServiceError::Invalid(_)) => {
                    skipped += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            grades.push(grade.clone());
            let export = StudentExport {
                rubric: rubric.clone(),
                grade,
            };
            let json = serde_json::to_string_pretty(&export).map_err(|e| {
                ServiceError::Invalid(format!("cannot encode student {student_id}: {e}"))
            })?;
            let path = dir.join(format!("{student_id}.json"));
            let tmp = path.with_extension("part~");
            std::fs::write(&tmp, json + "\n")?;
            std::fs::rename(&tmp, &path)?;
            written.push(path);
            students += 1;
        }
        // A student who is no longer graded must not keep an exported file.
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "json")
                && entry.file_name() != "manifest.json"
                && !written.contains(&path)
            {
                std::fs::remove_file(path)?;
            }
        }
        grades.sort_by(|a, b| a.name.cmp(&b.name).then(a.student_id.cmp(&b.student_id)));
        let path = dir.join(GRADES_CSV);
        let tmp = path.with_extension("part~");
        std::fs::write(&tmp, grades_csv(&grades))?;
        std::fs::rename(&tmp, &path)?;
        let by_question = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. })
            && parsed.criteria.iter().any(|c| c.question_label().is_some());
        let questions_path = dir.join(QUIZ_QUESTIONS_CSV);
        if by_question {
            let versions = |id: u64| {
                let file = assignment
                    .raw_dir()
                    .join(id.to_string())
                    .join(tata_core::quiz::FILE);
                std::fs::read_to_string(file)
                    .ok()
                    .and_then(|t| serde_json::from_str::<tata_core::quiz::Answers>(&t).ok())
                    .map_or_else(HashMap::new, |a| {
                        a.answers.into_iter().map(|a| (a.slot, a.item_id)).collect()
                    })
            };
            let tmp = questions_path.with_extension("part~");
            std::fs::write(
                &tmp,
                quiz_questions_csv(&question_rows(&grades, &parsed, versions)),
            )?;
            std::fs::rename(&tmp, &questions_path)?;
        } else if questions_path.exists() {
            std::fs::remove_file(&questions_path)?;
        }
        let manifest = ExportManifest {
            key,
            rubric,
            students,
            skipped,
            quiz_questions: by_question,
            exported_at: now_secs(),
        };
        let json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| ServiceError::Invalid(format!("cannot encode the manifest: {e}")))?;
        let path = dir.join("manifest.json");
        let tmp = path.with_extension("part~");
        std::fs::write(&tmp, json + "\n")?;
        std::fs::rename(&tmp, &path)?;
        Ok(manifest)
    }

    /// Every graded student's per-question rows for a quiz, with the
    /// grades they came from left out when they no longer fit the rubric.
    fn quiz_rows(&self, assignment: &Assignment) -> Result<(Vec<QuestionRow>, Vec<u64>)> {
        let key = AssignmentKey {
            course_id: assignment.course_id,
            assignment_id: assignment.id,
        };
        let rubric = self.grading_setup(key)?.rubric.ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let rubric = self.workspace().rubric(&rubric)?;
        if !rubric.criteria.iter().any(|c| c.question_label().is_some()) {
            return Err(ServiceError::Invalid(
                "the rubric does not group criteria by question (question = \"Q1\"), so there \
                 are no per-question scores"
                    .into(),
            ));
        }
        let reviewed = self.pipeline.store.reviewed(assignment.id)?;
        let mut grades = Vec::new();
        let mut stale = Vec::new();
        for (student_id, record) in tata_pipeline::load_grades(&self.pipeline, assignment.id)? {
            match self.grade_view(assignment, &rubric, student_id, &record, &reviewed) {
                Ok(g) => grades.push(g),
                Err(ServiceError::Invalid(_)) => stale.push(student_id),
                Err(e) => return Err(e),
            }
        }
        grades.sort_by(|a, b| a.name.cmp(&b.name).then(a.student_id.cmp(&b.student_id)));
        let versions = |id: u64| {
            let file = assignment
                .raw_dir()
                .join(id.to_string())
                .join(tata_core::quiz::FILE);
            std::fs::read_to_string(file)
                .ok()
                .and_then(|t| serde_json::from_str::<tata_core::quiz::Answers>(&t).ok())
                .map_or_else(HashMap::new, |a| {
                    a.answers.into_iter().map(|a| (a.slot, a.item_id)).collect()
                })
        };
        Ok((question_rows(&grades, &rubric, versions), stale))
    }

    /// Sends each student's per-question scores and comments to a classic
    /// quiz; Canvas then totals the attempt itself. A dry run unless
    /// confirmed with its plan id.
    pub async fn publish_quiz_questions(
        &self,
        key: AssignmentKey,
        options: &QuizPublishOptions,
    ) -> Result<QuizPublishReport> {
        use tata_core::workspace::Source;
        let assignment = self.canvas_assignment(key)?;
        let Source::Quiz {
            quiz_id: Some(quiz_id),
        } = assignment.source
        else {
            return Err(ServiceError::Invalid(format!(
                "{key} is not a classic quiz: Canvas takes per-question scores only for those. \
                 For a New Quiz, enter export/quiz-questions.csv in its grader."
            )));
        };
        let (mut rows, stale) = self.quiz_rows(&assignment)?;
        let stale_why = |&id: &u64| {
            let name = self.student_name(assignment.course_id, id);
            (name, "graded with an older rubric; grade again".to_owned())
        };
        let mut skipped: Vec<(String, String)> = stale.iter().map(stale_why).collect();
        if let Some(student) = options.student {
            rows.retain(|r| r.student_id == student);
        }
        // Canvas's own question points win; the rubric's are scaled to them.
        let scaled = std::fs::read_to_string(assignment.dir.join(tata_core::quiz::QUESTIONS_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .map_or_else(Vec::new, |q| scale_to_canvas(&mut rows, &q));
        let canvas = self.canvas()?;
        let attempts: HashMap<u64, tata_canvas::models::QuizSubmission> = canvas
            .quiz_submissions(assignment.course_id, quiz_id)
            .await?
            .into_iter()
            .map(|s| (s.user_id, s))
            .collect();
        let mut by_student: BTreeMap<u64, Vec<QuestionRow>> = BTreeMap::new();
        for row in rows {
            by_student.entry(row.student_id).or_default().push(row);
        }
        by_student.retain(|id, student_rows| {
            let why = match attempts.get(id) {
                None => Some("no attempt at this quiz on Canvas"),
                Some(a) if !a.is_scorable() => Some("the attempt is not handed in yet"),
                Some(_) if student_rows.iter().any(|r| r.item_id.is_empty()) => {
                    Some("no question id for an answer; import the quiz report again")
                }
                Some(_) => None,
            };
            if let Some(why) = why {
                skipped.push((student_rows[0].name.clone(), why.to_owned()));
            }
            why.is_none()
        });
        let plan_id = quiz_plan_id(&by_student, &attempts);
        let mut report = QuizPublishReport {
            key,
            dry_run: !options.confirm,
            plan_id: plan_id.clone(),
            students: by_student.len(),
            rows: by_student.values().flatten().cloned().collect(),
            skipped,
            scaled,
            sent: None,
            failed: Vec::new(),
        };
        if !options.confirm {
            return Ok(report);
        }
        if options.plan_id.as_deref() != Some(plan_id.as_str()) {
            return Err(ServiceError::Invalid(
                "the scores changed since the dry run you reviewed (or no plan id was given); \
                 review the new dry run and send again"
                    .into(),
            ));
        }
        if let Some(lock) = self.pipeline.store.run_lock(assignment.id)? {
            return Err(ServiceError::Store(tata_core::store::StoreError::Locked(
                lock,
            )));
        }
        let canvas = &canvas;
        let mut sent = 0;
        for (id, student_rows) in &by_student {
            match send_quiz_scores(
                canvas,
                assignment.course_id,
                quiz_id,
                &attempts[id],
                student_rows,
            )
            .await
            {
                Ok(()) => sent += 1,
                Err(e) => report
                    .failed
                    .push((student_rows[0].name.clone(), e.to_string())),
            }
        }
        report.sent = Some(sent);
        Ok(report)
    }

    // ----- publishing -----

    /// Every graded student's ratings and feedback in effect (TA edits
    /// applied), and the students whose grade no longer fits the rubric.
    fn effective_grades(
        &self,
        assignment: &Assignment,
        rubric: &tata_core::rubric::Rubric,
    ) -> Result<(Vec<tata_canvas::publish::StudentGrade>, Vec<u64>)> {
        let store = &self.pipeline.store;
        let mut grades = Vec::new();
        let mut stale = Vec::new();
        for (student_id, record) in tata_pipeline::load_grades(&self.pipeline, assignment.id)? {
            let Ok(scored) = tata_pipeline::score_student(
                store,
                rubric,
                assignment.id,
                student_id,
                &record.response,
            )?
            else {
                stale.push(student_id);
                continue;
            };
            grades.push(tata_canvas::publish::StudentGrade {
                student_id,
                ratings: scored
                    .report
                    .rows
                    .iter()
                    .map(|r| (r.rating.clone(), r.feedback.clone()))
                    .collect(),
            });
        }
        Ok((grades, stale))
    }

    /// Students a plan cannot post because TATA has no current grade for
    /// them: the rubric changed after grading, or they submitted on Canvas
    /// but were never graded.
    fn ungradeable(
        &self,
        assignment: &Assignment,
        graded: &[tata_canvas::publish::StudentGrade],
        stale: &[u64],
    ) -> Result<Vec<(u64, String)>> {
        let mut out: Vec<(u64, String)> = stale
            .iter()
            .map(|id| {
                (
                    *id,
                    "the rubric changed after grading; grade again".to_owned(),
                )
            })
            .collect();
        for sub in self.pipeline.store.submissions(assignment.id)? {
            let known = graded.iter().any(|g| g.student_id == sub.student_id)
                || stale.contains(&sub.student_id);
            if sub.submitted_at.is_some() && !sub.excused && !known {
                out.push((sub.student_id, "submitted but not graded yet".to_owned()));
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    /// Reads Canvas and builds a plan for [`Self::publish_grades`], with what
    /// would stop it from being sent. Writes nothing.
    async fn prepare_publish(
        &self,
        key: AssignmentKey,
        options: &PublishOptions,
    ) -> Result<Prepared> {
        let assignment = self.canvas_assignment(key)?;
        let settings = self.workspace().settings(&assignment)?;
        let rubric_name = settings.grading.rubric.clone().ok_or_else(|| {
            ServiceError::Invalid("no rubric is chosen for this assignment".into())
        })?;
        let rubric = self.workspace().rubric(&rubric_name)?;
        let coding = settings.publish.labels.coding(&settings.grading.prompts);
        let (grades, stale) = self.effective_grades(&assignment, &rubric)?;
        let client = self.canvas()?;
        let manifest = assignment.dir.join("canvas").join("publish.json");
        let plan_options = tata_canvas::publish::PlanOptions {
            no_rubric: options.no_rubric,
            overwrite: options.overwrite,
            last_posted: last_posted(&manifest),
            no_mark_missing: options.no_mark_missing,
            replace_rubric: options.replace_rubric,
            link: read_json::<tata_canvas::rubric::RubricLink>(&link_path(&assignment))
                .filter(|l| l.library_rubric == rubric_name),
            reuse: self.sibling_rubric(&assignment, &rubric_name),
            share_descriptions: settings.publish.sync_descriptions,
            handed_in_elsewhere: discussion_posters(&assignment),
        };
        let mut plan = tata_canvas::publish::plan(
            &client,
            key.course_id,
            key.assignment_id,
            &rubric,
            coding,
            &grades,
            &plan_options,
        )
        .await
        .map_err(publish_error)?;
        plan.skipped
            .extend(self.ungradeable(&assignment, &grades, &stale)?);
        // A grade the rubric outgrew is still a local grade; it is held back
        // in `skipped` with its own reason.
        plan.ungraded_submitters
            .retain(|s| !stale.contains(&s.student_id));
        // A scores-only run makes no rubric claim, so the recorded rubric is
        // not compared.
        // A rubric TATA itself linked or pushed is a known change.
        let linked_here = plan
            .link
            .as_ref()
            .is_some_and(|l| Some(l.rubric_id) == plan.existing_rubric);
        let manifest_check = if options.no_rubric || linked_here {
            Ok(())
        } else {
            check_publish_manifest(&manifest, plan.existing_rubric).map_err(|e| e.to_string())
        };
        let lock = self.pipeline.store.run_lock(assignment.id)?;
        let mut blockers = Vec::new();
        if let Some(problem) = &plan.rubric_problem {
            blockers.push(problem.clone());
        }
        if let Err(e) = &manifest_check {
            blockers.push(e.clone());
        }
        if let Some(lock) = &lock {
            blockers.push(tata_core::store::StoreError::Locked(lock.clone()).to_string());
        }
        let notes = plan.notes.clone();
        // The manifest keeps every planned score, even when this run only
        // touches ungraded rows or one student.
        let all_grades = plan.grades.clone();
        let already_graded = narrow_plan(&mut plan, options)?;
        if let Some(why) = ungraded_refusal(&plan, |s| self.submitter_name(plan.course_id, s)) {
            blockers.push(why);
        }
        if let Some(why) =
            unmuted_refusal(&plan, options, |id| self.student_name(plan.course_id, id))
        {
            blockers.push(why);
        }
        if let Some(why) = quiz_refusal(&assignment, options) {
            blockers.push(why);
        }
        Ok(Prepared {
            assignment,
            client,
            manifest,
            plan,
            all_grades,
            already_graded,
            manifest_check,
            lock,
            blockers,
            notes,
        })
    }

    /// Refuses a confirmed send the plan itself rules out, before anything
    /// is written.
    fn check_sendable(&self, prepared: &Prepared) -> Result<()> {
        let plan = &prepared.plan;
        let refusal = prepared
            .manifest_check
            .clone()
            .err()
            .or_else(|| plan.rubric_problem.clone())
            .or_else(|| ungraded_refusal(plan, |s| self.submitter_name(plan.course_id, s)));
        refusal.map_or(Ok(()), |why| Err(ServiceError::Invalid(why)))
    }

    /// Plans publishing an assignment's grades to Canvas. Nothing is sent
    /// unless `confirm` is true; then the plan is executed, verified, and
    /// recorded in `canvas/publish.json`. `verify_only` reads Canvas and
    /// reports differences without writing; `ungraded_only` only fills rows
    /// Canvas has not graded.
    pub async fn publish_grades(
        &self,
        key: AssignmentKey,
        options: PublishOptions,
    ) -> Result<PublishReport> {
        if options.verify_only && options.confirm {
            return Err(ServiceError::Invalid(
                "--verify-only sends nothing; drop --yes".into(),
            ));
        }
        let prepared = self.prepare_publish(key, &options).await?;
        let Prepared {
            assignment,
            client,
            manifest,
            plan,
            all_grades,
            already_graded,
            lock,
            ..
        } = &prepared;
        if options.confirm {
            self.check_sendable(&prepared)?;
            if let Some(why) = quiz_refusal(assignment, &options) {
                return Err(ServiceError::Invalid(why));
            }
        }
        let id = plan_id(plan, &options);
        let report = |dry_run, outcome| {
            let mut report = self.publish_report(key, plan, *already_graded, dry_run, outcome);
            report.plan_id.clone_from(&id);
            report.blockers.clone_from(&prepared.blockers);
            report.notes.clone_from(&prepared.notes);
            report.quiz = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });
            report
        };
        let saved = assignment.dir.join("canvas").join(PLAN_FILE);
        if options.confirm {
            check_plan_id(&saved, &options, &id, &report(true, None))?;
        }
        // Nothing to send: no rubric is created and no manifest is written.
        if options.confirm && plan.grades.is_empty() && plan.mark_missing.is_empty() {
            return Ok(report(
                false,
                Some(PublishOutcome::nothing(plan.existing_rubric)),
            ));
        }
        // Grades go only into an assignment students cannot see yet, read
        // from Canvas just now, unless the operator explicitly accepts it.
        if options.confirm
            && let Some(why) =
                unmuted_refusal(plan, &options, |id| self.student_name(plan.course_id, id))
        {
            return Err(ServiceError::Invalid(why));
        }
        let outcome = if options.verify_only {
            let done = tata_canvas::publish::verify(client, plan)
                .await
                .map_err(publish_error)?;
            Some(publish_outcome(done))
        } else if options.confirm {
            if let Some(lock) = lock {
                return Err(ServiceError::Store(tata_core::store::StoreError::Locked(
                    lock.clone(),
                )));
            }
            let done = tata_canvas::publish::execute(client, plan)
                .await
                .map_err(publish_error)?;
            write_publish_manifest(assignment, &plan.criteria, all_grades, &done, manifest)?;
            if let Some(used) = &done.rubric {
                let name = rubric_name_of(self.workspace(), assignment)?;
                // Without a link of its own, the library rubric's owner is the
                // one a sibling assignment's link records.
                let owner = plan
                    .link
                    .as_ref()
                    .map(|l| l.owner)
                    .or_else(|| self.sibling_owner(assignment, &name));
                record_link(assignment, &name, owner, plan, &done, used)?;
            }
            // The grades are on Canvas and recorded; now prove students
            // cannot see them.
            if !options.allow_unmuted && !done.visible.is_empty() {
                let who: Vec<String> = done
                    .visible
                    .iter()
                    .map(|id| format!("{} ({id})", self.student_name(key.course_id, *id)))
                    .collect();
                return Err(ServiceError::Invalid(format!(
                    "posted {} grade(s), but Canvas released {} to students (posted_at is \
                     set): {}. Students can see these grades now; hide them in Canvas and \
                     check the grade posting policy is Manual",
                    done.posted.len(),
                    who.len(),
                    who.join(", ")
                )));
            }
            Some(publish_outcome(done))
        } else {
            let dry = report(true, None);
            save_plan(&saved, &options, &dry)?;
            return Ok(dry);
        };
        Ok(report(!options.confirm, outcome))
    }

    /// Whether new grades stay hidden from students until someone posts
    /// them in Canvas (read from Canvas now; false when Canvas does not say).
    pub async fn grades_hidden(&self, key: AssignmentKey) -> Result<bool> {
        self.canvas_assignment(key)?;
        let assignment = self
            .canvas()?
            .assignment(key.course_id, key.assignment_id)
            .await?;
        Ok(assignment.grades_hidden())
    }

    /// Changes who can see an assignment's grades on Canvas: hold new ones
    /// until released, hide those already shown, or release them all.
    pub async fn set_grade_access(
        &self,
        key: AssignmentKey,
        access: GradeAccess,
    ) -> Result<GradeAccessReport> {
        self.canvas_assignment(key)?;
        let canvas = self.canvas()?;
        let message = match access {
            GradeAccess::Hold => {
                canvas.set_post_manually(key.assignment_id, true).await?;
                "Grades entered from now on stay hidden until you release them.".to_owned()
            }
            GradeAccess::Hide => {
                canvas.hide_grades(key.assignment_id).await?;
                "Grades students could see are hidden again; Canvas may take a moment.".to_owned()
            }
            GradeAccess::Release => {
                canvas.post_grades(key.assignment_id).await?;
                "Every graded student can now see their grade; Canvas may take a moment.".to_owned()
            }
        };
        Ok(GradeAccessReport {
            key,
            access,
            message,
        })
    }

    /// The last dry run of an assignment (any front end), with the options
    /// it was made with.
    pub fn last_publish_plan(
        &self,
        key: AssignmentKey,
    ) -> Result<Option<(PublishOptions, PublishReport)>> {
        let path = self.assignment(key)?.dir.join("canvas").join(PLAN_FILE);
        Ok(read_plans(&path)
            .pop()
            .map(|saved| (saved.options, saved.report)))
    }

    /// The last dry run made with the same options as `options` (any front
    /// end), so several plans (one per student, say) can be reviewed first
    /// and then each sent.
    pub fn reviewed_publish_plan(
        &self,
        key: AssignmentKey,
        options: &PublishOptions,
    ) -> Result<Option<PublishReport>> {
        let path = self.assignment(key)?.dir.join("canvas").join(PLAN_FILE);
        let wanted = plan_options(options);
        Ok(read_plans(&path)
            .into_iter()
            .rev()
            .find(|saved| plan_options(&saved.options) == wanted)
            .map(|saved| saved.report))
    }

    /// The report shared by a plan, a send, and a verify.
    fn publish_report(
        &self,
        key: AssignmentKey,
        plan: &tata_canvas::publish::Plan,
        already_graded: usize,
        dry_run: bool,
        outcome: Option<PublishOutcome>,
    ) -> PublishReport {
        let name = |id| self.student_name(key.course_id, id);
        PublishReport {
            key,
            dry_run,
            quiz: false,
            plan_id: String::new(),
            points_possible: plan.points_possible,
            existing_rubric: plan.existing_rubric,
            no_rubric: plan.no_rubric,
            rubric_mismatch: plan.rubric_problem.clone(),
            replaces_rubric: plan.replaces_rubric,
            reuses_rubric: plan.reuse_rubric,
            criteria: plan
                .criteria
                .iter()
                .map(|c| PublishedCriterion {
                    name: c.name.clone(),
                    points: c.points,
                    ratings: c
                        .ratings
                        .iter()
                        .map(|r| (r.label.clone(), r.points))
                        .collect(),
                })
                .collect(),
            grades: plan
                .grades
                .iter()
                .map(|g| PublishRow {
                    student_id: g.student_id,
                    name: name(g.student_id),
                    score: g.score,
                    current: g.current.entered_score,
                    changes: g.differs,
                })
                .collect(),
            skipped: plan
                .skipped
                .iter()
                .map(|(id, why)| (name(*id), why.clone()))
                .collect(),
            hand_graded: plan
                .hand_graded
                .iter()
                .map(|h| HandGradedRow {
                    student_id: h.student_id,
                    name: name(h.student_id),
                    canvas: h.canvas,
                    planned: h.planned,
                })
                .collect(),
            placeholders: plan
                .placeholders
                .iter()
                .map(|p| PlaceholderRow {
                    student_id: p.student_id,
                    name: name(p.student_id),
                    canvas: p.canvas,
                    planned: p.planned,
                })
                .collect(),
            ungraded_submitters: plan
                .ungraded_submitters
                .iter()
                .map(|s| UngradedSubmitterRow {
                    student_id: s.student_id,
                    name: self.submitter_name(key.course_id, s),
                    submitted_at: s.submitted_at.clone(),
                })
                .collect(),
            already_graded,
            mark_missing: plan.mark_missing.iter().map(|id| name(*id)).collect(),
            not_marked: plan
                .not_marked
                .iter()
                .map(|(id, why)| (name(*id), why.clone()))
                .collect(),
            late_deductions: plan.late_deductions.iter().map(|id| name(*id)).collect(),
            grades_hidden: plan.hidden,
            changes_visible: plan
                .grades
                .iter()
                .filter(|g| g.differs && g.current.posted)
                .count(),
            held: plan
                .grades
                .iter()
                .filter(|g| g.current.entered_score.is_some() && !g.current.posted)
                .count(),
            blockers: Vec::new(),
            notes: Vec::new(),
            outcome,
        }
    }

    /// Drafts a rubric from the assignment's instructions with its grading
    /// model. With `save_as`, the draft is stored in the library under that
    /// (new) name; an existing rubric is never overwritten.
    pub async fn draft_rubric(
        &self,
        key: AssignmentKey,
        save_as: Option<&str>,
    ) -> Result<RubricDraft> {
        let assignment = self.assignment(key)?;
        // Check the name before spending minutes of model time.
        if let Some(name) = save_as {
            check_library_name(name)?;
        }
        if let Some(name) = save_as
            && self
                .workspace()
                .library_names(LibraryKind::Rubric)?
                .iter()
                .any(|n| n == name)
        {
            return Err(ServiceError::Invalid(format!(
                "a rubric named '{name}' already exists; choose another name"
            )));
        }
        // A quiz's rubric follows its questions: no model is needed.
        if matches!(assignment.source, tata_core::workspace::Source::Quiz { .. })
            && let Some(questions) =
                std::fs::read_to_string(assignment.dir.join(tata_core::quiz::QUESTIONS_FILE))
                    .ok()
                    .and_then(|t| serde_json::from_str::<tata_core::quiz::Questions>(&t).ok())
        {
            let starter = tata_core::quiz::starter_rubric(&questions);
            let toml = starter.to_toml();
            let rubric = match save_as {
                Some(name) => self.save_rubric(name, &toml)?,
                None => rubric_view("draft", toml, &starter),
            };
            return Ok(RubricDraft {
                saved_as: save_as.map(str::to_owned),
                unstated: Vec::new(),
                rubric,
            });
        }
        let description =
            std::fs::read_to_string(assignment.dir.join(tata_canvas::fetch::DESCRIPTION_FILE))
                .map_err(|_| {
                    ServiceError::Invalid("no assignment instructions yet; run fetch first".into())
                })?;
        let instructions = tata_convert::html::to_markdown(&description);
        let provider_name = self.grading_setup(key)?.provider.ok_or_else(|| {
            ServiceError::Invalid("choose a model for this assignment first".into())
        })?;
        let provider = self.workspace().provider(&provider_name)?;
        let api_key = self.pipeline.secrets.provider_key(&provider);
        let draft = tata_llm::rubric_gen::draft_rubric(&provider, api_key, &instructions)
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        let toml = draft.rubric.to_toml();
        let rubric = match save_as {
            Some(name) => self.save_rubric(name, &toml)?,
            None => rubric_view("draft", toml, &draft.rubric),
        };
        Ok(RubricDraft {
            saved_as: save_as.map(str::to_owned),
            unstated: draft.unstated,
            rubric,
        })
    }

    // ----- names -----

    /// Renames a course (only in TATA; Canvas keeps its name, and
    /// re-importing does not undo it).
    pub fn rename_course(&self, course_id: u64, name: &str) -> Result<()> {
        let course = self.workspace().course(course_id)?;
        Self::write_name(&course.config_path(), "course", name)
    }

    /// Renames an assignment (only in TATA, like [`Self::rename_course`]).
    pub fn rename_assignment(&self, key: AssignmentKey, name: &str) -> Result<()> {
        let assignment = self.assignment(key)?;
        Self::write_name(&assignment.config_path(), "assignment", name)
    }

    /// Takes an assignment out of TATA; Canvas is not touched. Its files move
    /// to the workspace's `.tata/removed`, its grades and edits are kept, and
    /// importing it again brings everything back. Returns where it went.
    pub fn remove_assignment(&self, key: AssignmentKey) -> Result<std::path::PathBuf> {
        let assignment = self.assignment(key)?;
        self.refuse_while_running(&assignment)?;
        Ok(self.workspace().remove_assignment(&assignment)?)
    }

    /// Takes a course and all its assignments out of TATA, as
    /// [`Self::remove_assignment`] does.
    pub fn remove_course(&self, course_id: u64) -> Result<std::path::PathBuf> {
        let course = self.workspace().course(course_id)?;
        for assignment in self.workspace().assignments(&course)? {
            self.refuse_while_running(&assignment)?;
        }
        Ok(self.workspace().remove_course(&course)?)
    }

    fn refuse_while_running(&self, assignment: &Assignment) -> Result<()> {
        if self.pipeline.store.run_lock(assignment.id)?.is_some() {
            return Err(ServiceError::Invalid(format!(
                "'{}' is running; stop it first",
                assignment.name
            )));
        }
        Ok(())
    }

    fn write_name(path: &std::path::Path, section: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ServiceError::Invalid("the name is empty".to_owned()));
        }
        let mut file = tata_core::edit::TomlFile::open(path)?;
        file.set(section, "name", name)?;
        file.save()?;
        Ok(())
    }

    // ----- models -----

    fn catalog_path(&self) -> std::path::PathBuf {
        self.workspace().state_dir().join("models-catalog.json")
    }

    /// The model catalog (a downloaded copy if there is one, else the
    /// snapshot bundled with TATA).
    pub fn catalog(&self) -> tata_llm::catalog::Catalog {
        tata_llm::catalog::Catalog::load(Some(&self.catalog_path()))
    }

    /// Providers to start a model from: local servers, then by name.
    pub fn model_presets(&self) -> Vec<tata_llm::catalog::Preset> {
        self.catalog().presets()
    }

    /// The catalog's models of a preset.
    pub fn catalog_models(&self, preset_id: &str) -> Vec<tata_llm::catalog::ModelInfo> {
        self.catalog().models(preset_id)
    }

    /// Downloads the current catalog; returns how many presets it has.
    pub async fn refresh_catalog(&self) -> Result<usize> {
        let catalog = tata_llm::catalog::refresh(&self.catalog_path())
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))?;
        Ok(catalog.presets().len())
    }

    /// The models a server offers right now.
    pub async fn available_models(
        &self,
        base_url: &str,
        api_key: Option<String>,
    ) -> Result<Vec<String>> {
        tata_llm::probe::list_models(base_url, api_key.as_deref())
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))
    }

    /// Sends a model a one-word request. Without `api_key`, a saved model's
    /// key comes from the keyring or environment.
    pub async fn test_model(
        &self,
        provider: &tata_core::provider::Provider,
        api_key: Option<String>,
    ) -> Result<tata_llm::probe::TestReport> {
        let key = api_key
            .filter(|k| !k.trim().is_empty())
            .or_else(|| self.pipeline.secrets.provider_key(provider));
        tata_llm::probe::test(provider, key.as_deref())
            .await
            .map_err(|e| ServiceError::Invalid(e.to_string()))
    }

    /// Saves a model to the library under `provider.name` (replacing one of
    /// that name). API keys belong in the keyring, never in this file.
    pub fn save_provider(&self, provider: &tata_core::provider::Provider) -> Result<()> {
        check_library_name(&provider.name)?;
        let problems = provider.problems();
        if !problems.is_empty() {
            return Err(ServiceError::Invalid(problems.join("; ")));
        }
        // Keys go in the keyring, not the file: only a `${VAR}` reference
        // is written, or a literal key the file already held (so editing a
        // hand-written model does not leave it without its key).
        let on_disk = self
            .workspace()
            .provider(&provider.name)
            .ok()
            .and_then(|p| p.api_key);
        let mut saved = provider.clone();
        saved.api_key = saved
            .api_key
            .filter(|k| k.starts_with("${") || on_disk.as_ref() == Some(k));
        let text = saved.to_toml();
        let path = self
            .workspace()
            .library_path(LibraryKind::Provider, &provider.name);
        std::fs::write(&path, text)
            .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))?;
        Ok(())
    }

    /// Assignments whose settings use a rubric or prompt.
    fn library_users(&self, kind: LibraryKind, name: &str) -> Result<Vec<String>> {
        let ws = self.workspace();
        let mut users = Vec::new();
        for course in ws.courses()? {
            for assignment in ws.assignments(&course)? {
                let grading = ws.settings(&assignment)?.grading;
                let in_use = match kind {
                    LibraryKind::Rubric => grading.rubric.as_deref() == Some(name),
                    LibraryKind::Prompt => grading.prompts.iter().any(|p| p == name),
                    LibraryKind::Provider => grading.provider.as_deref() == Some(name),
                };
                if in_use {
                    users.push(assignment.name);
                }
            }
        }
        Ok(users)
    }

    /// Deletes a rubric or prompt, unless an assignment still uses it.
    pub fn delete_library_item(&self, kind: LibraryKind, name: &str) -> Result<()> {
        let users = self.library_users(kind, name)?;
        if !users.is_empty() {
            return Err(ServiceError::Invalid(format!(
                "'{name}' is still used by: {}. Choose another one there first",
                users.join("; ")
            )));
        }
        let path = self.workspace().library_path(kind, name);
        std::fs::remove_file(&path)
            .map_err(|_| ServiceError::NotFound(format!("nothing named '{name}' in the library")))
    }

    /// Renames a rubric or prompt, and every setting that refers to it
    /// (workspace, course, and assignment files).
    pub fn rename_library_item(&self, kind: LibraryKind, from: &str, to: &str) -> Result<()> {
        check_library_name(to)?;
        let ws = self.workspace();
        let names = ws.library_names(kind)?;
        if !names.iter().any(|n| n == from) {
            return Err(ServiceError::NotFound(format!(
                "nothing named '{from}' in the library"
            )));
        }
        if names.iter().any(|n| n == to) {
            return Err(ServiceError::Invalid(format!(
                "'{to}' already exists; choose another name"
            )));
        }
        let mut files = vec![ws.config_path()];
        for course in ws.courses()? {
            files.push(course.config_path());
            files.extend(ws.assignments(&course)?.iter().map(Assignment::config_path));
        }
        // A prompt named only by the built-in default must be written out.
        let default_uses = kind == LibraryKind::Prompt
            && tata_core::settings::Settings::default()
                .grading
                .prompts
                .iter()
                .any(|p| p == from);
        for path in files.iter().filter(|p| p.is_file()) {
            let mut file = TomlFile::open(path)?;
            let changed = match kind {
                LibraryKind::Rubric | LibraryKind::Provider => {
                    let key = if kind == LibraryKind::Rubric {
                        "rubric"
                    } else {
                        "provider"
                    };
                    let uses = file
                        .get("grading", key)
                        .and_then(|v| v.as_str())
                        .is_some_and(|v| v == from);
                    if uses {
                        file.set("grading", key, to)?;
                    }
                    uses
                }
                LibraryKind::Prompt => {
                    let current: Option<Vec<String>> = file
                        .get("grading", "prompts")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect()
                        });
                    let write_default =
                        current.is_none() && default_uses && *path == ws.config_path();
                    let list = current.unwrap_or_else(|| {
                        tata_core::settings::Settings::default().grading.prompts
                    });
                    if write_default || list.iter().any(|p| p == from) {
                        let mut array = tata_core::edit::Array::new();
                        for p in &list {
                            array.push(if p == from { to } else { p.as_str() });
                        }
                        file.set("grading", "prompts", array)?;
                        true
                    } else {
                        false
                    }
                }
            };
            if changed {
                file.save()?;
            }
        }
        std::fs::rename(ws.library_path(kind, from), ws.library_path(kind, to))?;
        Ok(())
    }

    /// Removes a model from the library.
    /// Adds a model to the library (or replaces one of that name), filling
    /// the address and output mode from a preset when one is named.
    pub fn add_model(&self, request: &NewModel) -> Result<ModelView> {
        let preset = request
            .preset
            .as_deref()
            .map(|id| {
                self.model_presets()
                    .into_iter()
                    .find(|p| p.id == id)
                    .ok_or_else(|| {
                        ServiceError::NotFound(format!(
                            "no preset '{id}'; tata model presets lists them"
                        ))
                    })
            })
            .transpose()?;
        let base_url = request
            .base_url
            .clone()
            .or_else(|| preset.as_ref().map(|p| p.base_url.clone()))
            .ok_or_else(|| ServiceError::Invalid("give a preset or a base URL".into()))?;
        let mode = match request.mode.as_deref() {
            Some(mode) => serde_json::from_value(serde_json::json!(mode)).map_err(|_| {
                ServiceError::Invalid(format!(
                    "unknown mode '{mode}'; expected tool_call, json_schema, or json"
                ))
            })?,
            None => preset
                .as_ref()
                .and_then(|p| {
                    self.catalog_models(&p.id)
                        .into_iter()
                        .find(|m| m.id == request.model)
                })
                .map_or_else(Default::default, |m| m.mode),
        };
        // Replacing a model keeps its key and temperature unless the request
        // gives new ones; a key never follows the model to another server.
        let existing = self.workspace().provider(&request.name).ok();
        let api_key = request.key_env.as_ref().map_or_else(
            || {
                existing
                    .as_ref()
                    .filter(|old| same_server(&old.base_url, &base_url))
                    .and_then(|old| old.api_key.clone())
            },
            |var| Some(format!("${{{var}}}")),
        );
        let provider = tata_core::provider::Provider {
            name: request.name.clone(),
            base_url,
            model: request.model.clone(),
            mode,
            api_key,
            temperature: request
                .temperature
                .or_else(|| existing.and_then(|old| old.temperature)),
        };
        self.save_provider(&provider)?;
        self.model(&provider.name)
    }

    /// A library model, without its key.
    pub fn model(&self, name: &str) -> Result<ModelView> {
        let provider = self.workspace().provider(name)?;
        // Only a `${VAR}` reference is shown; a literal key never leaves.
        let key = match &provider.api_key {
            Some(reference) if reference.starts_with("${") => Some(reference.clone()),
            Some(_) => Some("in the model's file".to_owned()),
            None => self
                .pipeline
                .secrets
                .provider_key(&provider)
                .map(|_| "keyring".to_owned()),
        };
        Ok(ModelView {
            name: provider.name.clone(),
            base_url: provider.base_url.clone(),
            model: provider.model.clone(),
            mode: serde_json::to_value(provider.mode)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            key,
        })
    }

    /// Deletes a model, like any library item: refused while an assignment
    /// still grades with it.
    pub fn delete_provider(&self, name: &str) -> Result<()> {
        self.delete_library_item(LibraryKind::Provider, name)
    }

    /// A library prompt's text.
    pub fn prompt(&self, name: &str) -> Result<PromptView> {
        let text = self.workspace().prompt(name).map_err(|_| {
            ServiceError::NotFound(format!("no prompt named '{name}' in the library"))
        })?;
        Ok(PromptView {
            name: name.to_owned(),
            text,
        })
    }

    /// Saves a library prompt (new or replacing one of that name). Grading
    /// redoes the students whose prompt changed on the next run.
    pub fn save_prompt(&self, name: &str, text: &str) -> Result<PromptView> {
        check_library_name(name)?;
        if text.trim().is_empty() {
            return Err(ServiceError::Invalid("a prompt cannot be empty".into()));
        }
        let path = self.workspace().library_path(LibraryKind::Prompt, name);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, text)?;
        self.prompt(name)
    }

    // ----- running stages -----

    /// Runs stages and waits, reporting progress to `sink`.
    pub async fn run(
        &self,
        key: AssignmentKey,
        stages: &[StageName],
        options: RunOptions,
        cancel: &CancellationToken,
        sink: &Sink,
    ) -> Result<Vec<StageSummary>> {
        let assignment = self.assignment(key)?;
        let stages: Vec<tata_pipeline::Stage> = if stages.is_empty() {
            tata_pipeline::Stage::ALL.to_vec()
        } else {
            stages.iter().copied().map(Into::into).collect()
        };
        let grade = tata_pipeline::GradeScope {
            force: options.force,
            students: options.named_students(),
            unscored: options.unscored,
        };
        Ok(self
            .pipeline
            .run_stages_with(&stages, &assignment, grade, cancel, sink)
            .await?
            .into_iter()
            .map(|(stage, s)| summary(stage, s))
            .collect())
    }

    /// Starts stages in the background and returns a job id to poll with
    /// [`Service::job_status`]. Must be called inside a tokio runtime.
    pub fn start_run(
        &self,
        key: AssignmentKey,
        stages: Vec<StageName>,
        options: RunOptions,
    ) -> Result<JobStatus> {
        self.assignment(key)?; // fail fast on an unknown assignment
        if let Some(lock) = self.pipeline.store.run_lock(key.assignment_id)? {
            return Err(ServiceError::Store(tata_core::store::StoreError::Locked(
                lock,
            )));
        }
        let id = self
            .next_job
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let status = JobStatus {
            job_id: id,
            key,
            state: JobState::Running,
            stage: None,
            done: 0,
            total: 0,
            finished_stages: Vec::new(),
            failures: Vec::new(),
            notices: Vec::new(),
            error: None,
        };
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id,
                Job {
                    status: status.clone(),
                    cancel: cancel.clone(),
                },
            );
        let jobs = Arc::clone(&self.jobs);
        let sink: Sink = Arc::new(move |event| {
            if let Some(job) = jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(&id)
            {
                apply(&mut job.status, event);
            }
        });
        let service = self.clone();
        tokio::spawn(async move {
            let result = service.run(key, &stages, options, &cancel, &sink).await;
            if let Some(job) = service
                .jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(&id)
            {
                job.status.stage = None;
                job.status.state = match &result {
                    Err(e) => {
                        job.status.error = Some(e.to_string());
                        JobState::Failed
                    }
                    Ok(_) if cancel.is_cancelled() => JobState::Cancelled,
                    Ok(_) => JobState::Finished,
                };
            }
        });
        Ok(status)
    }

    pub fn job_status(&self, job_id: u64) -> Result<JobStatus> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&job_id)
            .map(|j| j.status.clone())
            .ok_or_else(|| ServiceError::NotFound(format!("no job {job_id} in this session")))
    }

    pub fn jobs(&self) -> Vec<JobStatus> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|j| j.status.clone())
            .collect()
    }

    /// Asks a job to stop after the students in progress.
    pub fn cancel_job(&self, job_id: u64) -> Result<JobStatus> {
        if let Some(job) = self
            .jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&job_id)
        {
            job.cancel.cancel();
        }
        self.job_status(job_id)
    }
}

/// The exported grades as a spreadsheet: a student per row, with the score
/// and each criterion's points. Starts with a byte-order mark, without which
/// Excel garbles accented names.
fn grades_csv(grades: &[GradeView]) -> String {
    let mut out = String::from("\u{feff}");
    let mut header = vec![
        "Student".to_owned(),
        "ID".to_owned(),
        "Score".to_owned(),
        "Out of".to_owned(),
    ];
    if let Some(first) = grades.first() {
        header.extend(
            first
                .criteria
                .iter()
                .map(|c| format!("{} ({})", c.name, tata_core::rubric::fmt_pts(c.max_points))),
        );
    }
    header.extend(["Edited".to_owned(), "Reviewed".to_owned()]);
    let rows = grades.iter().map(|g| {
        let mut row = vec![
            g.name.clone(),
            g.student_id.to_string(),
            csv_number(g.total),
            csv_number(g.max),
        ];
        row.extend(g.criteria.iter().map(|c| csv_number(c.points)));
        let edited = g.criteria.iter().any(|c| c.edit.is_some());
        let yes = |x: bool| if x { "yes" } else { "" }.to_owned();
        row.extend([yes(edited), yes(g.reviewed)]);
        row
    });
    for row in std::iter::once(header).chain(rows) {
        let cells: Vec<String> = row.iter().map(|cell| csv_cell(cell)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Scales each question's rubric points to what it is worth on Canvas,
/// saying which questions were scaled.
fn scale_to_canvas(
    rows: &mut [QuestionRow],
    questions: &tata_core::quiz::Questions,
) -> Vec<String> {
    let mut scaled = Vec::new();
    for slot in &questions.slots {
        let Some(worth) = slot.points.filter(|p| *p > 0.0) else {
            continue;
        };
        let mut noted = false;
        for row in rows.iter_mut().filter(|r| r.question == slot.label) {
            if row.max_points > 0.0 && (row.max_points - worth).abs() > 1e-9 {
                if !noted {
                    scaled.push(format!(
                        "{} is worth {worth} on Canvas and {} in the rubric",
                        slot.label, row.max_points
                    ));
                    noted = true;
                }
                row.points = (row.points * worth / row.max_points * 100.0).round() / 100.0;
                row.max_points = worth;
            }
        }
    }
    scaled
}

/// Identifies exactly what a per-question send would write.
fn quiz_plan_id(
    by_student: &BTreeMap<u64, Vec<QuestionRow>>,
    attempts: &HashMap<u64, tata_canvas::models::QuizSubmission>,
) -> String {
    let mut hash = tata_core::hash::InputHash::new().text("quiz-publish-v1");
    for (id, rows) in by_student {
        if let Some(attempt) = attempts.get(id) {
            hash = hash.text(&format!("{id} {} {:?}", attempt.id, attempt.attempt));
        }
        for r in rows {
            hash = hash.text(&format!("{} {} {}", r.item_id, r.points, r.comment));
        }
    }
    hash.finish().chars().take(16).collect()
}

/// One student's question scores and comments, in one request.
async fn send_quiz_scores(
    canvas: &tata_canvas::CanvasClient,
    course_id: u64,
    quiz_id: u64,
    attempt: &tata_canvas::models::QuizSubmission,
    rows: &[QuestionRow],
) -> std::result::Result<(), tata_canvas::CanvasError> {
    let questions = rows
        .iter()
        .map(|r| {
            (
                r.item_id.clone(),
                tata_canvas::models::QuestionScore {
                    score: r.points,
                    comment: r.comment.clone(),
                },
            )
        })
        .collect();
    canvas
        .score_quiz_questions(course_id, quiz_id, attempt, &questions)
        .await
}

/// Every graded student's share of each question the rubric groups
/// criteria by: points, the version they were given, and the comment.
fn question_rows(
    grades: &[GradeView],
    rubric: &tata_core::rubric::Rubric,
    versions: impl Fn(u64) -> HashMap<String, String>,
) -> Vec<QuestionRow> {
    let mut labels: Vec<String> = Vec::new();
    let mut question_of = HashMap::new();
    for c in &rubric.criteria {
        if let (Some(label), Ok(slug)) = (c.question_label(), c.slug()) {
            if !labels.contains(&label) {
                labels.push(label.clone());
            }
            question_of.insert(slug, label);
        }
    }
    let mut rows = Vec::new();
    for g in grades {
        let versions = versions(g.student_id);
        for label in &labels {
            let criteria: Vec<&CriterionGrade> = g
                .criteria
                .iter()
                .filter(|c| question_of.get(&c.criterion) == Some(label))
                .collect();
            let comments: Vec<String> = criteria
                .iter()
                .filter_map(|c| {
                    let f = c.feedback.as_deref()?.trim();
                    (!f.is_empty()).then(|| {
                        if criteria.len() == 1 {
                            f.to_owned()
                        } else {
                            format!("{}: {f}", c.name)
                        }
                    })
                })
                .collect();
            rows.push(QuestionRow {
                student_id: g.student_id,
                name: g.name.clone(),
                question: label.clone(),
                item_id: versions.get(label).cloned().unwrap_or_default(),
                points: criteria.iter().map(|c| c.points).sum(),
                max_points: criteria.iter().map(|c| c.max_points).sum(),
                comment: comments.join("\n\n"),
            });
        }
    }
    rows
}

/// One row per student and question, to enter beside that question in
/// Canvas's grader.
fn quiz_questions_csv(rows: &[QuestionRow]) -> String {
    let mut out = String::from("\u{feff}");
    let header = [
        "Student", "ID", "Question", "Version", "Points", "Out of", "Comment",
    ];
    out.push_str(&header.join(","));
    out.push_str("\r\n");
    for r in rows {
        let row = [
            r.name.clone(),
            r.student_id.to_string(),
            r.question.clone(),
            r.item_id.clone(),
            csv_number(r.points),
            csv_number(r.max_points),
            r.comment.clone(),
        ];
        let cells: Vec<String> = row.iter().map(|cell| csv_cell(cell)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Points without floating-point noise (0.3, not 0.30000000000000004).
fn csv_number(x: f64) -> String {
    ((x * 1e4).round() / 1e4).to_string()
}

/// One CSV cell. Text a spreadsheet would run as a formula (a student picks
/// their own name) is marked as text.
fn csv_cell(text: &str) -> String {
    let formula =
        text.starts_with(['=', '+', '-', '@', '\t', '\r']) && text.parse::<f64>().is_err();
    let text = if formula {
        format!("'{text}")
    } else {
        text.to_owned()
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// Human-readable analysis, exactly as `tata analyze` prints it.
pub fn analysis_text(a: &Analysis) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} graded · mean {:.1} · median {:.1} · sd {:.1} · range {:.1}–{:.1} of {}",
        a.graded, a.mean, a.median, a.stdev, a.lowest, a.highest, a.max_points
    );
    let bands: Vec<String> = a.bands.iter().map(|(b, n)| format!("{b}: {n}")).collect();
    let _ = writeln!(out, "bands  {}", bands.join("  "));
    if a.edited > 0 {
        let _ = writeln!(out, "{} student(s) have hand edits", a.edited);
    }
    for c in &a.criteria {
        let counts: Vec<String> = c.ratings.iter().map(|(l, n)| format!("{l} {n}")).collect();
        let _ = writeln!(
            out,
            "\n{} ({} pts): avg {:.0} %, full credit {:.0} %, zero {:.0} %\n  {}",
            c.name,
            c.points,
            c.mean_percent,
            c.full_credit,
            c.zero_credit,
            counts.join(" · ")
        );
    }
    out
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The spreadsheet of an export, in `export/`.
const GRADES_CSV: &str = "grades.csv";
/// A quiz graded per question: one row per student and question.
const QUIZ_QUESTIONS_CSV: &str = "quiz-questions.csv";

const CHANGE_LOG: &str = "submission_changes.jsonl";

/// Whole seconds in `days`; `None` when the value is not finite, negative, or
/// overflows a `Duration` (which would otherwise panic).
fn days_to_secs(days: f64) -> Option<u64> {
    std::time::Duration::try_from_secs_f64(days * 86_400.0)
        .ok()
        .map(|d| d.as_secs())
}

const STATUSES: [&str; 5] = ["none", "late", "missing", "extended", "excused"];

fn check_status_request(r: &StatusRequest) -> Result<()> {
    if !STATUSES.contains(&r.status.as_str()) {
        return Err(ServiceError::Invalid(format!(
            "student {}: unknown status '{}'; expected none, late, missing, extended, or excused",
            r.student_id, r.status
        )));
    }
    match r.days {
        Some(_) if r.status != "late" => Err(ServiceError::Invalid(format!(
            "student {}: days only applies to 'late'",
            r.student_id
        ))),
        Some(days) if days_to_secs(days).is_none() => Err(ServiceError::Invalid(format!(
            "student {}: days must be a finite, non-negative number",
            r.student_id
        ))),
        _ => Ok(()),
    }
}

/// Reads `uid,status[,days]` lines (a header row and `#` comments are
/// allowed), as exported from a spreadsheet.
pub fn parse_status_csv(text: &str) -> Result<Vec<StatusRequest>> {
    let mut rows = Vec::new();
    let mut first = true;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = index + 1;
        let bad = |what: String| ServiceError::Invalid(format!("line {at}: {what}"));
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        let head = cols.first().copied().unwrap_or_default();
        if std::mem::take(&mut first)
            && ["uid", "id", "student", "student_id", "user_id"]
                .iter()
                .any(|h| head.eq_ignore_ascii_case(h))
        {
            continue;
        }
        let student_id = head.parse().map_err(|_| {
            bad(format!(
                "expected a student id first (or a header of uid, id, student, student_id, or \
                 user_id), got {head:?}"
            ))
        })?;
        let status = cols
            .get(1)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| bad("a status is missing".to_owned()))?
            .to_lowercase();
        let days = match cols.get(2).copied().filter(|d| !d.is_empty()) {
            Some(days) => Some(
                days.parse::<f64>()
                    .map_err(|_| bad(format!("bad days '{days}'")))?,
            ),
            None => None,
        };
        let request = StatusRequest {
            student_id,
            status,
            days,
        };
        check_status_request(&request).map_err(|e| bad(e.to_string()))?;
        rows.push(request);
    }
    Ok(rows)
}

/// The status word Canvas reports; an explicit override wins over its
/// computed flags.
fn submission_status(sub: &Submission) -> String {
    if sub.excused {
        return "excused".into();
    }
    if let Some(status) = sub
        .late_policy_status
        .as_deref()
        .filter(|status| !status.is_empty())
    {
        return status.to_owned();
    }
    if sub.missing {
        "missing".into()
    } else if sub.late {
        "late".into()
    } else {
        "none".into()
    }
}

/// Whether a student's submission was downloaded or converted here.
fn has_local_files(assignment: &Assignment, student_id: u64) -> bool {
    let raw = assignment.raw_dir().join(student_id.to_string());
    std::fs::read_dir(raw).is_ok_and(|mut files| files.next().is_some())
        || assignment
            .processed_dir()
            .join(format!("{student_id}.md"))
            .is_file()
}

/// One stored submission as the CLI, app, and MCP see it. `totals` already
/// hold Canvas points (see [`Service::content_scores`]); without one the
/// score columns stay empty rather than mixing scales.
fn submission_row(
    sub: &Submission,
    names: &HashMap<u64, String>,
    totals: &HashMap<u64, f64>,
) -> SubmissionRow {
    let content = totals.get(&sub.student_id).copied();
    let deducted = sub.points_deducted;
    SubmissionRow {
        student_id: sub.student_id,
        name: names
            .get(&sub.student_id)
            .cloned()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| sub.student_id.to_string()),
        submitted_at: sub.submitted_at.clone(),
        status: submission_status(sub),
        seconds_late: sub.seconds_late,
        points_deducted: deducted,
        content_score: content,
        final_score: content.map(|content| (content - deducted).max(0.0)),
        not_fetched: false,
    }
}

/// Students per grade band, best band first.
fn grade_bands(totals: &[f64], max_points: f64) -> Vec<(String, usize)> {
    let mut bands: Vec<(String, usize)> = ["90-100", "80-89", "70-79", "60-69", "0-59"]
        .iter()
        .map(|b| ((*b).to_owned(), 0))
        .collect();
    for t in totals {
        let pct = if max_points > 0.0 {
            t / max_points * 100.0
        } else {
            0.0
        };
        let band = match pct {
            p if p >= 90.0 => 0,
            p if p >= 80.0 => 1,
            p if p >= 70.0 => 2,
            p if p >= 60.0 => 3,
            _ => 4,
        };
        bands[band].1 += 1;
    }
    bands
}

fn criterion_analysis(
    rubric: &tata_core::rubric::Rubric,
    reports: &[tata_core::score::ScoreReport],
) -> Vec<CriterionAnalysis> {
    rubric
        .criteria
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let rows: Vec<_> = reports.iter().filter_map(|r| r.rows.get(i)).collect();
            #[allow(clippy::cast_precision_loss)]
            let count = rows.len().max(1) as f64;
            let mean_points = rows.iter().map(|r| r.points).sum::<f64>() / count;
            #[allow(clippy::cast_precision_loss)]
            let share = |hits: usize| hits as f64 / count * 100.0;
            CriterionAnalysis {
                criterion: c.slug().unwrap_or_default(),
                name: c.name.clone(),
                points: c.pts,
                mean_points,
                mean_percent: if c.pts > 0.0 {
                    mean_points / c.pts * 100.0
                } else {
                    0.0
                },
                full_credit: share(rows.iter().filter(|r| r.points >= c.pts).count()),
                zero_credit: share(rows.iter().filter(|r| r.points <= 0.0).count()),
                ratings: c
                    .levels()
                    .iter()
                    .rev()
                    .map(|l| {
                        let n = rows
                            .iter()
                            .filter(|r| r.rating.eq_ignore_ascii_case(l.label))
                            .count();
                        (l.label.to_owned(), n)
                    })
                    .collect(),
            }
        })
        .collect()
}

/// Library item names become file names: letters, digits, spaces, `-`,
/// `_`, and `.`, but no leading dot and no `..`.
fn check_library_name(name: &str) -> Result<()> {
    let ok = !name.trim().is_empty()
        && !name.starts_with('.')
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_ .".contains(c));
    if ok {
        Ok(())
    } else {
        Err(ServiceError::Invalid(
            "names may use letters, digits, spaces, '-', '_' and '.' (not leading, not '..')"
                .into(),
        ))
    }
}

/// Keeps only what `--student` and `--ungraded-only` ask for; returns how many
/// rows were left out because Canvas already graded them.
fn narrow_plan(plan: &mut tata_canvas::publish::Plan, options: &PublishOptions) -> Result<usize> {
    if let Some(student) = options.student {
        plan.grades.retain(|g| g.student_id == student);
        plan.mark_missing.retain(|id| *id == student);
        plan.skipped.retain(|(id, _)| *id == student);
        plan.hand_graded.retain(|h| h.student_id == student);
        plan.placeholders.retain(|p| p.student_id == student);
        plan.ungraded_submitters.retain(|s| s.student_id == student);
        plan.not_marked.retain(|(id, _)| *id == student);
        plan.late_deductions.retain(|id| *id == student);
        if plan.grades.is_empty()
            && plan.mark_missing.is_empty()
            && plan.skipped.is_empty()
            && plan.hand_graded.is_empty()
            && plan.placeholders.is_empty()
            && plan.ungraded_submitters.is_empty()
            && plan.not_marked.is_empty()
        {
            return Err(ServiceError::Invalid(format!(
                "student {student} has no planned grade for this assignment"
            )));
        }
    }
    Ok(if options.ungraded_only {
        let total = plan.grades.len();
        // Excused rows are graded with no score; never regrade them.
        plan.grades.retain(|g| !g.current.is_graded());
        total - plan.grades.len()
    } else {
        0
    })
}

/// Puts the notes written here back into a fresh import: a description that
/// differs from what Canvas said at the last sync, and level guidance.
fn keep_local_notes(
    imported: &mut tata_canvas::rubric::Imported,
    link: &tata_canvas::rubric::RubricLink,
    old: &tata_core::rubric::Rubric,
) {
    for (new, linked) in imported.rubric.criteria.iter_mut().zip(&imported.criteria) {
        let Some(old_slug) = link
            .criteria
            .iter()
            .find(|c| c.canvas_id == linked.canvas_id)
            .map(|c| c.slug.as_str())
        else {
            continue;
        };
        let Some(before) = old
            .criteria
            .iter()
            .find(|c| c.slug().ok().as_deref() == Some(old_slug))
        else {
            continue;
        };
        let canvas_said = link
            .synced
            .criteria
            .iter()
            .find(|c| c.id == linked.canvas_id)
            .map_or("", |c| c.long_description.trim());
        // Canvas has no notion of questions: keep the local grouping.
        new.question.clone_from(&before.question);
        new.each.clone_from(&before.each);
        if !before.desc.trim().is_empty()
            && (before.desc.trim() != canvas_said || new.desc.is_empty())
        {
            new.desc.clone_from(&before.desc);
        }
        for level in &mut new.levels {
            if level.guidance.is_empty()
                && let Some(kept) = before
                    .levels()
                    .iter()
                    .find(|l| l.label.eq_ignore_ascii_case(&level.label))
            {
                kept.guidance.clone_into(&mut level.guidance);
            }
        }
    }
}

/// Reads back what Canvas saved and fails if it differs from what was sent.
async fn verify_push(
    client: &CanvasClient,
    course_id: u64,
    used: &tata_canvas::models::Rubric,
    desired: &[tata_canvas::models::RubricCriterion],
    share: bool,
) -> Result<()> {
    let saved = client.rubric(course_id, used.id).await?;
    let mut expected = desired.to_vec();
    for (want, got) in expected.iter_mut().zip(&saved.data) {
        want.id.clone_from(&got.id);
    }
    let drift = tata_canvas::rubric::changes(&saved.data, &expected, share);
    if drift.is_empty() {
        return Ok(());
    }
    Err(ServiceError::Invalid(format!(
        "Canvas did not save the rubric as sent: {}",
        drift
            .iter()
            .map(|c| format!("{}: {}", c.criterion, c.what))
            .collect::<Vec<_>>()
            .join("; ")
    )))
}

/// The criteria for a new rubric: Canvas gives it new ids.
fn without_ids(
    criteria: &[tata_canvas::models::RubricCriterion],
) -> Vec<tata_canvas::models::RubricCriterion> {
    criteria
        .iter()
        .cloned()
        .map(|mut c| {
            c.id.clear();
            for r in &mut c.ratings {
                r.id.clear();
            }
            c
        })
        .collect()
}

fn change_view(c: tata_canvas::rubric::Change) -> RubricChange {
    RubricChange {
        criterion: c.criterion,
        what: c.what,
        structural: c.structural,
    }
}

/// The local criterion slugs, in the rubric's own order (the order the
/// criteria sent to Canvas are built in).
fn link_slugs(rubric: &tata_core::rubric::Rubric) -> Vec<String> {
    rubric
        .criteria
        .iter()
        .map(|c| c.slug().unwrap_or_default())
        .collect()
}

fn rubric_name_of(ws: &Workspace, assignment: &Assignment) -> Result<String> {
    ws.settings(assignment)?
        .grading
        .rubric
        .ok_or_else(|| ServiceError::Invalid("no rubric is chosen for this assignment".into()))
}

/// Remembers which Canvas rubric and criteria a publish used, keeping who
/// owns the rubric when a link already existed.
fn record_link(
    assignment: &Assignment,
    library_rubric: &str,
    owner: Option<tata_canvas::rubric::Owner>,
    plan: &tata_canvas::publish::Plan,
    outcome: &tata_canvas::publish::Outcome,
    used: &tata_canvas::models::Rubric,
) -> Result<()> {
    let owner = owner.unwrap_or(tata_canvas::rubric::Owner::Tata);
    let criteria = plan
        .criteria
        .iter()
        .zip(&outcome.criterion_ids)
        .map(|(c, id)| tata_canvas::rubric::LinkedCriterion {
            slug: c.slug.clone(),
            canvas_id: id.clone(),
        })
        .collect();
    write_link(
        assignment,
        &tata_canvas::rubric::RubricLink {
            rubric_id: used.id,
            library_rubric: library_rubric.to_owned(),
            owner,
            criteria,
            synced: tata_canvas::rubric::CanvasRubric::from_rubric(used),
            synced_at: now_secs(),
        },
    )
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn link_path(assignment: &Assignment) -> std::path::PathBuf {
    assignment
        .dir
        .join("canvas")
        .join(tata_canvas::rubric::LINK_FILE)
}

fn write_link(assignment: &Assignment, link: &tata_canvas::rubric::RubricLink) -> Result<()> {
    let path = link_path(assignment);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = serde_json::to_string_pretty(link)
        .map_err(|e| ServiceError::Invalid(format!("cannot encode the rubric link: {e}")))?;
    let tmp = path.with_extension("part~");
    std::fs::write(&tmp, text + "\n")?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Pairs each local criterion with the Canvas criterion of the same name and
/// points (unscaled), when every one has exactly one.
fn match_criteria(
    rubric: &tata_core::rubric::Rubric,
    canvas: &tata_canvas::rubric::CanvasRubric,
) -> Option<Vec<tata_canvas::rubric::LinkedCriterion>> {
    if rubric.criteria.len() != canvas.criteria.len() {
        return None;
    }
    rubric
        .criteria
        .iter()
        .map(|c| {
            let mut found = canvas.criteria.iter().filter(|r| {
                r.description.trim().eq_ignore_ascii_case(c.name.trim())
                    && (r.points - c.pts).abs() < 1e-6
            });
            let only = found.next()?;
            found
                .next()
                .is_none()
                .then(|| tata_canvas::rubric::LinkedCriterion {
                    slug: c.slug().unwrap_or_default(),
                    canvas_id: only.id.clone(),
                })
        })
        .collect()
}

/// Whether two model addresses reach the same server (scheme, host, and
/// port), so a key for one may be sent to the other.
#[must_use]
pub fn same_server(a: &str, b: &str) -> bool {
    match (url::Url::parse(a.trim()), url::Url::parse(b.trim())) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => a.trim() == b.trim(),
    }
}

/// The reviewed dry runs, next to `publish.json`: the last one for each set
/// of options, oldest first.
const PLAN_FILE: &str = "plan.json";

/// How many option sets `plan.json` remembers; older ones are dropped.
const PLANS_KEPT: usize = 64;

#[derive(serde::Deserialize, serde::Serialize)]
struct SavedPlan {
    options: PublishOptions,
    report: PublishReport,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(untagged)]
enum SavedPlans {
    Many {
        plans: Vec<SavedPlan>,
    },
    /// The single slot earlier versions wrote.
    One(Box<SavedPlan>),
}

/// The options that define a plan: everything but whether and how it is
/// sent.
fn plan_options(options: &PublishOptions) -> PublishOptions {
    PublishOptions {
        confirm: false,
        verify_only: false,
        allow_unmuted: false,
        plan_id: None,
        ..options.clone()
    }
}

/// A digest of everything a confirmed run would send, and of the choices
/// that shaped it.
fn plan_id(plan: &tata_canvas::publish::Plan, options: &PublishOptions) -> String {
    let choices = format!(
        "{:?}",
        (
            options.student,
            options.ungraded_only,
            options.no_rubric,
            options.overwrite,
            options.no_mark_missing,
            options.replace_rubric,
            plan.reuse_rubric,
        )
    );
    let mut hash = tata_core::hash::InputHash::new()
        .text(&choices)
        .text(&format!("{:?}", plan.criteria))
        .text(&format!("{:?}", plan.existing_rubric));
    for g in &plan.grades {
        hash = hash.text(&format!(
            "{} {:?} {:?} {}",
            g.student_id, g.criteria, g.current.entered_score, g.current.workflow_state
        ));
    }
    hash.text(&format!("{:?}", plan.mark_missing))
        .finish()
        .chars()
        .take(16)
        .collect()
}

fn read_plans(path: &Path) -> Vec<SavedPlan> {
    let Some(saved) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
    else {
        return Vec::new();
    };
    match saved {
        SavedPlans::Many { plans } => plans,
        SavedPlans::One(plan) => vec![*plan],
    }
}

/// Records a dry run, replacing an earlier one made with the same options.
fn save_plan(path: &Path, options: &PublishOptions, report: &PublishReport) -> Result<()> {
    let options = plan_options(options);
    let mut plans = read_plans(path);
    plans.retain(|saved| plan_options(&saved.options) != options);
    plans.push(SavedPlan {
        options,
        report: report.clone(),
    });
    let excess = plans.len().saturating_sub(PLANS_KEPT);
    plans.drain(..excess);
    let text = serde_json::to_string_pretty(&SavedPlans::Many { plans })
        .map_err(|e| ServiceError::Invalid(format!("cannot encode the plan: {e}")))?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("part~");
    std::fs::write(&tmp, text + "\n")?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Refuses a send whose plan is not the one reviewed, saying what changed
/// when that dry run is still on disk.
fn check_plan_id(
    saved: &Path,
    options: &PublishOptions,
    id: &str,
    now: &PublishReport,
) -> Result<()> {
    let Some(reviewed) = options.plan_id.as_deref() else {
        return Err(ServiceError::Invalid(
            "review a dry run first, then send with the plan id it returned".into(),
        ));
    };
    if reviewed == id {
        return Ok(());
    }
    let changes = read_plans(saved)
        .into_iter()
        .rev()
        .find(|old| old.report.plan_id == reviewed)
        .map(|old| plan_changes(&old.options, &old.report, options, now))
        .filter(|changes| !changes.is_empty())
        .map_or_else(
            || "feedback or Canvas changed".to_owned(),
            |changes| changes.join("; "),
        );
    Err(ServiceError::Invalid(format!(
        "the plan changed since the dry run you reviewed ({changes}); review the new dry run \
         and send again"
    )))
}

/// What differs between two plans, in words a TA reads.
fn plan_changes(
    old_options: &PublishOptions,
    old: &PublishReport,
    options: &PublishOptions,
    new: &PublishReport,
) -> Vec<String> {
    let mut out = Vec::new();
    if plan_options(old_options) != plan_options(options) {
        out.push("this send uses other options than the dry run".to_owned());
    }
    if old.criteria.len() != new.criteria.len()
        || old
            .criteria
            .iter()
            .zip(&new.criteria)
            .any(|(a, b)| a.name != b.name || (a.points - b.points).abs() > 1e-9)
    {
        out.push("the rubric changed".to_owned());
    }
    for g in &new.grades {
        match old.grades.iter().find(|o| o.student_id == g.student_id) {
            None => out.push(format!("{} added", g.name)),
            Some(o) if (o.score - g.score).abs() > 1e-9 => {
                out.push(format!("{} {} → {}", g.name, o.score, g.score));
            }
            Some(o) if o.current != g.current => {
                out.push(format!("{} changed on Canvas", g.name));
            }
            Some(_) => {}
        }
    }
    for o in &old.grades {
        if !new.grades.iter().any(|g| g.student_id == o.student_id) {
            out.push(format!("{} no longer sent", o.name));
        }
    }
    if old.mark_missing != new.mark_missing {
        out.push("who is marked missing changed".to_owned());
    }
    out
}

/// A publish plan with what is needed to act on it.
struct Prepared {
    assignment: Assignment,
    client: CanvasClient,
    manifest: std::path::PathBuf,
    plan: tata_canvas::publish::Plan,
    /// Every planned grade before `--student` / `--ungraded-only` narrowed it.
    all_grades: Vec<tata_canvas::publish::PlannedGrade>,
    already_graded: usize,
    manifest_check: std::result::Result<(), String>,
    lock: Option<tata_core::store::RunLock>,
    blockers: Vec<String>,
    notes: Vec<String>,
}

/// What a TA should know about a plan that does not stop it.
fn publish_error(e: tata_canvas::publish::PublishError) -> ServiceError {
    match e {
        tata_canvas::publish::PublishError::Canvas(c) => ServiceError::Canvas(c),
        tata_canvas::publish::PublishError::Mismatch(m) => ServiceError::Invalid(m),
    }
}

/// Why this plan would leave students who submitted without a grade, when it
/// would.
fn ungraded_refusal(
    plan: &tata_canvas::publish::Plan,
    name: impl Fn(&tata_canvas::publish::UngradedSubmitter) -> String,
) -> Option<String> {
    let who: Vec<String> = plan
        .ungraded_submitters
        .iter()
        .map(|s| format!("{} ({})", name(s), s.student_id))
        .collect();
    (!who.is_empty()).then(|| {
        format!(
            "{} student(s) submitted on Canvas but have no local grade: {}; fetch and grade \
             before sending, or publish the graded students one at a time with --student",
            who.len(),
            who.join(", ")
        )
    })
}

/// Why a confirmed send to a quiz is refused: a total posted from here is
/// replaced when a question is graded on Canvas, unless that is accepted.
fn quiz_refusal(assignment: &Assignment, options: &PublishOptions) -> Option<String> {
    let quiz = matches!(assignment.source, tata_core::workspace::Source::Quiz { .. });
    let classic = matches!(
        assignment.source,
        tata_core::workspace::Source::Quiz { quiz_id: Some(_) }
    );
    (quiz && !options.quiz_total && !options.verify_only).then(|| {
        let instead = if classic {
            "Send each question's score and comment instead (Send question scores on the \
             Publish tab, or `tata quiz publish`)"
        } else {
            "A New Quiz takes per-question scores only in its own grader: enter them from \
             export/quiz-questions.csv (Export)"
        };
        format!(
            "This is a quiz: Canvas scores it from its questions, and grading a question there \
             later replaces a total sent from here. {instead}, or send the total anyway \
             (--quiz-total)."
        )
    })
}

/// Why sending this plan would show grades to students before review, when
/// it would and the operator has not accepted that: the assignment posts
/// grades automatically, or a changing row's grade is already posted.
fn unmuted_refusal(
    plan: &tata_canvas::publish::Plan,
    options: &PublishOptions,
    name: impl Fn(u64) -> String,
) -> Option<String> {
    if options.allow_unmuted {
        return None;
    }
    // Rows that already match Canvas are not sent, so they show nothing new.
    let sends = plan.grades.iter().any(|g| g.differs) || !plan.mark_missing.is_empty();
    if sends && !plan.hidden {
        return Some(
            "the Canvas assignment posts grades automatically, so students would see these \
             grades immediately; hold its grades first (Hold grades on the Publish tab, or \
             `tata grades hold`), or send anyway (--allow-unmuted)"
                .to_owned(),
        );
    }
    let posted: Vec<String> = plan
        .grades
        .iter()
        .filter(|g| g.differs && g.current.posted)
        .map(|g| format!("{} ({})", name(g.student_id), g.student_id))
        .collect();
    (!posted.is_empty()).then(|| {
        format!(
            "{} can already see {} grade on Canvas, so a change shows at once; hide the \
             assignment's grades first (Hide grades on the Publish tab, or `tata grades \
             hide`), publish the other students one at a time, or send anyway \
             (--allow-unmuted)",
            posted.join(", "),
            if posted.len() == 1 {
                "their"
            } else {
                "each one's"
            }
        )
    })
}

fn publish_outcome(done: tata_canvas::publish::Outcome) -> PublishOutcome {
    PublishOutcome {
        hidden: done
            .posted
            .iter()
            .filter(|id| !done.visible.contains(id))
            .count(),
        visible_ids: done.visible,
        rubric_id: done.rubric_id,
        created_rubric: done.created_rubric,
        posted: done.posted.len(),
        posted_ids: done.posted,
        unchanged: done.unchanged.len(),
        unchanged_ids: done.unchanged,
        marked_missing: done.marked_missing,
        verified: done.mismatches.is_empty(),
        failed: done.failed,
        mismatches: done.mismatches,
    }
}

/// Refuses to send when Canvas's attached rubric is not the one the last
/// publish recorded.
fn check_publish_manifest(path: &Path, attached: Option<u64>) -> Result<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let old = match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) if value["rubric_id"].is_null() => {
            // A scores-only publish made no rubric claim; nothing to compare.
            return Ok(());
        }
        Ok(value) => value["rubric_id"].as_u64(),
        Err(_) => None,
    }
    .ok_or_else(|| {
        ServiceError::Invalid(format!(
            "{} is not a valid publish manifest; fix or remove it before sending",
            path.display()
        ))
    })?;
    let Some(attached) = attached else {
        return Ok(());
    };
    if old == attached {
        return Ok(());
    }
    Err(ServiceError::Invalid(format!(
        "Canvas carries rubric {attached} but {} records rubric {old}; refusing to guess which to use",
        path.display()
    )))
}

/// The score TATA last posted for each student, from `canvas/publish.json`.
/// Older manifests without `last_posted` count posted and unchanged rows.
fn last_posted(path: &Path) -> HashMap<u64, f64> {
    let Some(manifest) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return HashMap::new();
    };
    let Some(rows) = manifest["submissions"].as_object() else {
        return HashMap::new();
    };
    rows.iter()
        .filter_map(|(id, row)| {
            let score = row["last_posted"].as_f64().or_else(|| {
                matches!(row["status"].as_str(), Some("posted" | "unchanged"))
                    .then(|| row["score"].as_f64())
                    .flatten()
            })?;
            Some((id.parse().ok()?, score))
        })
        .collect()
}

/// Records what this publish did, so a later run can tell whether the
/// attachment changed. Rows this run never checked are recorded as
/// `skipped`, never as verified.
fn write_publish_manifest(
    assignment: &Assignment,
    criteria: &[tata_canvas::publish::PublicCriterion],
    grades: &[tata_canvas::publish::PlannedGrade],
    outcome: &tata_canvas::publish::Outcome,
    path: &Path,
) -> Result<()> {
    // Scores posted by earlier runs stay known, so a partial run does not
    // make them look entered by hand next time.
    let mut posted = last_posted(path);
    let status = |student_id: u64| {
        if outcome.posted.contains(&student_id) {
            "posted"
        } else if outcome.unchanged.contains(&student_id) {
            "unchanged"
        } else {
            "skipped"
        }
    };
    let mut manifest = serde_json::json!({
        "assignment_id": assignment.id,
        "rubric_id": outcome.rubric_id,
        "published_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        "criteria": criteria
            .iter()
            .zip(&outcome.criterion_ids)
            .map(|(c, id)| serde_json::json!({"name": c.name, "points": c.points, "criterion_id": id}))
            .collect::<Vec<_>>(),
        "submissions": grades
            .iter()
            .map(|g| {
                let status = status(g.student_id);
                if status != "skipped" {
                    posted.insert(g.student_id, g.score);
                }
                (
                    g.student_id.to_string(),
                    serde_json::json!({
                        "score": g.score,
                        "status": status,
                        "verified": status != "skipped" && !outcome.failed.contains(&g.student_id),
                        "last_posted": posted.get(&g.student_id),
                    }),
                )
            })
            .collect::<serde_json::Map<_, _>>(),
        "posted": outcome.posted,
        "unchanged": outcome.unchanged,
        "failed": outcome.failed,
    });
    if let Some(rows) = manifest["submissions"].as_object_mut() {
        // Students outside this plan keep the score TATA last posted.
        for (student_id, score) in &posted {
            rows.entry(student_id.to_string()).or_insert_with(
                || serde_json::json!({"status": "not planned", "last_posted": score}),
            );
        }
    }
    if outcome.rubric_id.is_none() {
        // Explicit: this publish used no Canvas rubric.
        manifest["rubric"] = serde_json::Value::Null;
    }
    let dir = assignment.dir.join("canvas");
    std::fs::create_dir_all(&dir)?;
    let text = serde_json::to_string_pretty(&manifest)
        .map_err(|e| ServiceError::Invalid(format!("cannot encode the publish manifest: {e}")))?;
    let tmp = path.with_extension("part~");
    std::fs::write(&tmp, text + "\n")?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

fn apply(status: &mut JobStatus, event: Event) {
    match event {
        Event::StageStarted { stage, total } => {
            status.stage = Some(stage.into());
            status.done = 0;
            status.total = total;
        }
        Event::Item {
            stage,
            student_id,
            status: item,
        } => {
            status.done += 1;
            if let ItemStatus::Failed(error) = item {
                status.failures.push(StudentFailure {
                    stage: stage.into(),
                    student_id,
                    error,
                });
            }
        }
        Event::Notice { message, .. } => status.notices.push(message),
        Event::StageFinished { stage, summary: s } => {
            status.finished_stages.push(summary(stage, s));
        }
    }
}

fn summary(stage: tata_pipeline::Stage, s: tata_pipeline::Summary) -> StageSummary {
    StageSummary {
        stage: stage.into(),
        done: s.done,
        unchanged: s.cached,
        skipped: s.skipped,
        failed: s.failed,
        cancelled: s.cancelled,
    }
}

fn edit_info(o: GradeOverride) -> EditInfo {
    EditInfo {
        criterion: o.criterion,
        source: o.source.as_str().to_owned(),
        updated_at: o.updated_at,
    }
}

fn rubric_view(name: &str, toml: String, rubric: &tata_core::rubric::Rubric) -> RubricView {
    RubricView {
        name: name.to_owned(),
        max_points: rubric.max_points(),
        criteria: rubric
            .criteria
            .iter()
            .map(|c| RubricCriterion {
                id: c.slug().unwrap_or_default(),
                name: c.name.clone(),
                description: c.desc.clone(),
                points: c.pts,
                scale: c.rating.to_string(),
                grading: c.grading.to_string(),
                levels: (0..c.level_count())
                    .rev()
                    .map(|i| {
                        let level = tata_core::rubric::RatingLevel(i);
                        (
                            c.level_label(level).unwrap_or_default().to_owned(),
                            c.points_for(level),
                        )
                    })
                    .collect(),
            })
            .collect(),
        toml,
    }
}

/// Whether `needle` occurs in `haystack` with no letter or digit right before
/// or after it.
fn contains_words(haystack: &str, needle: &str) -> bool {
    !needle.is_empty()
        && haystack.match_indices(needle).any(|(at, _)| {
            let before = haystack[..at].chars().next_back();
            let after = haystack[at + needle.len()..].chars().next();
            !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
        })
}

/// One student's counts in a discussion.
fn participation_row(
    student: &tata_core::store::Student,
    posts: &tata_core::discussion::Posts,
    thread: Option<&tata_core::discussion::Thread>,
    rules: tata_core::settings::Discussion,
) -> ParticipationRow {
    let words = |html: &str| {
        u32::try_from(
            tata_convert::html::to_markdown(html)
                .split_whitespace()
                .filter(|w| w.chars().any(char::is_alphanumeric))
                .count(),
        )
        .unwrap_or(u32::MAX)
    };
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let counted = |entries: Vec<&tata_core::discussion::Entry>| {
        count(
            entries
                .into_iter()
                .filter(|e| words(&e.message) >= rules.min_words)
                .count(),
        )
    };
    let counted_posts = counted(posts.posts().collect());
    let counted_replies = counted(posts.replies().collect());
    ParticipationRow {
        student_id: student.id,
        name: student.display_name().to_owned(),
        posts: count(posts.posts().count()),
        replies: count(posts.replies().count()),
        counted_posts,
        counted_replies,
        words: posts.entries.iter().map(|e| words(&e.message)).sum(),
        late: count(posts.entries.iter().filter(|e| posts.is_late(e)).count()),
        replies_received: thread.map_or(0, |t| count(t.replies_to(student.id).count())),
        last_at: posts
            .entries
            .iter()
            .filter_map(|e| e.created_at.clone())
            .max(),
        meets: rules.is_set().then_some(
            counted_posts >= rules.required_posts && counted_replies >= rules.required_replies,
        ),
    }
}

/// Students with at least one entry in the discussion an assignment grades,
/// from the last fetch; empty for other assignments. An assignment linked
/// to a topic shows no submissions on Canvas, so these count as submitted.
fn discussion_posters(assignment: &Assignment) -> HashSet<u64> {
    use tata_core::{discussion, workspace::Source};
    if !matches!(assignment.source, Source::Discussion { .. }) {
        return HashSet::new();
    }
    let Ok(dirs) = std::fs::read_dir(assignment.raw_dir()) else {
        return HashSet::new();
    };
    dirs.flatten()
        .filter(|dir| discussion::has_entries(&dir.path()))
        .filter_map(|dir| dir.file_name().to_str()?.parse().ok())
        .collect()
}

/// How a criterion's item ratings combine, in words for the review screen
/// ("the mean of the best 2 (each a reply)").
fn each_summary(each: &tata_core::rubric::Each) -> String {
    use tata_core::rubric::Combine;
    let item = &each.item;
    match (each.combine, each.count) {
        (Combine::Best, _) => format!("the best {item}"),
        (Combine::Worst, None) => format!("the weakest {item}"),
        (Combine::Mean, None) => format!("the mean of every {item}"),
        (Combine::Worst, Some(n)) => format!("the weakest of the best {n} (each a {item})"),
        (Combine::Mean, Some(n)) => format!("the mean of the best {n} (each a {item})"),
    }
}

/// Writes `value` as pretty JSON, creating the folder.
fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| ServiceError::Invalid(format!("{}: {e}", dir.display())))?;
    }
    let text =
        serde_json::to_string_pretty(value).map_err(|e| ServiceError::Invalid(e.to_string()))?;
    std::fs::write(path, text)
        .map_err(|e| ServiceError::Invalid(format!("{}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn exported_csv_quotes_text_and_defuses_formulas() {
        let criterion = CriterionGrade {
            criterion: "style".into(),
            name: "Style, tests".into(),
            description: String::new(),
            levels: Vec::new(),
            rating: "correct".into(),
            model_rating: "correct".into(),
            feedback: None,
            model_feedback: None,
            model_reasoning: None,
            each: None,
            items: Vec::new(),
            points: 0.1 + 0.2,
            max_points: 2.5,
            edit: None,
        };
        let grade = |student_id, name: &str| GradeView {
            student_id,
            name: name.to_owned(),
            total: 1.0,
            max: 2.5,
            reviewed: student_id == 10,
            criteria: vec![criterion.clone()],
        };
        assert_eq!(
            grades_csv(&[grade(10, "Zoë \"Z\" Ng"), grade(11, "=HYPERLINK(1)")]),
            "\u{feff}Student,ID,Score,Out of,\"Style, tests (2.5)\",Edited,Reviewed\r\n\
             \"Zoë \"\"Z\"\" Ng\",10,1,2.5,0.3,,yes\r\n\
             '=HYPERLINK(1),11,1,2.5,0.3,,\r\n"
        );
    }

    #[test]
    fn status_csv_takes_headers_comments_and_days() {
        let rows = parse_status_csv(
            "\u{feff}uid,status,days\n# late work\n10, Late, 1.5\n11,excused\n\n12,none,\n",
        )
        .unwrap();
        assert_eq!(
            rows,
            [
                StatusRequest {
                    student_id: 10,
                    status: "late".into(),
                    days: Some(1.5)
                },
                StatusRequest {
                    student_id: 11,
                    status: "excused".into(),
                    days: None
                },
                StatusRequest {
                    student_id: 12,
                    status: "none".into(),
                    days: None
                },
            ]
        );
        let err = parse_status_csv("10,missing,2\n").unwrap_err().to_string();
        assert!(
            err.contains("line 1") && err.contains("only applies to 'late'"),
            "{err}"
        );
        let err = parse_status_csv("ada,late\n").unwrap_err().to_string();
        assert!(err.contains("expected a student id"), "{err}");
    }

    #[test]
    fn last_posted_reads_new_and_old_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publish.json");
        assert!(last_posted(&path).is_empty(), "no manifest yet");
        std::fs::write(
            &path,
            json!({"submissions": {
                "10": {"score": 9.0, "status": "posted"},
                "11": {"score": 8.0, "status": "skipped"},
                "12": {"score": 7.0, "status": "skipped", "last_posted": 6.5},
                "13": {"status": "not planned", "last_posted": 5.0}
            }})
            .to_string(),
        )
        .unwrap();
        let posted = last_posted(&path);
        assert_eq!(posted.get(&10), Some(&9.0), "old manifests: posted rows");
        assert_eq!(posted.get(&11), None, "a skipped row was never sent");
        assert_eq!(posted.get(&12), Some(&6.5), "kept from an earlier run");
        assert_eq!(posted.get(&13), Some(&5.0));
    }

    /// Canvas JSON as the store holds it (mirrors `record_metadata`).
    fn sub(value: serde_json::Value) -> Submission {
        let canvas: tata_canvas::models::Submission = serde_json::from_value(value).unwrap();
        Submission {
            student_id: canvas.user_id,
            submitted_at: canvas.submitted_at,
            late: canvas.late,
            missing: canvas.missing,
            workflow_state: canvas.workflow_state,
            attempt: canvas.attempt,
            late_policy_status: canvas.late_policy_status,
            excused: canvas.excused.unwrap_or(false),
            seconds_late: canvas.seconds_late.unwrap_or(0),
            points_deducted: canvas.points_deducted.unwrap_or(0.0),
        }
    }

    #[test]
    fn status_prefers_an_explicit_override() {
        let cases = [
            (json!({"user_id": 1}), "none"),
            (json!({"user_id": 1, "late": true}), "late"),
            (json!({"user_id": 1, "missing": true}), "missing"),
            (
                json!({"user_id": 1, "late_policy_status": "extended"}),
                "extended",
            ),
            (
                json!({"user_id": 1, "late_policy_status": "none", "missing": true}),
                "none",
            ),
            (
                json!({"user_id": 1, "excused": true, "late_policy_status": "late"}),
                "excused",
            ),
        ];
        for (value, expected) in cases {
            assert_eq!(submission_status(&sub(value)), expected);
        }
    }

    #[test]
    fn a_row_carries_canvas_points_and_the_deduction() {
        let names = HashMap::from([(10, "Ada".to_owned())]);
        let totals = HashMap::from([(10, 10.0)]);
        let row = submission_row(
            &sub(json!({
                "user_id": 10, "late": true, "late_policy_status": "late",
                "seconds_late": 7200, "points_deducted": 1.5
            })),
            &names,
            &totals,
        );
        assert_eq!((row.name.as_str(), row.status.as_str()), ("Ada", "late"));
        assert_eq!((row.seconds_late, row.points_deducted), (7200, 1.5));
        assert_eq!(
            (row.content_score, row.final_score),
            (Some(10.0), Some(8.5)),
            "the total is already on Canvas's scale"
        );
    }

    #[test]
    fn a_deduction_never_makes_the_final_score_negative() {
        let totals = HashMap::from([(10, 3.0)]);
        let row = submission_row(
            &sub(json!({"user_id": 10, "points_deducted": 5.0})),
            &HashMap::new(),
            &totals,
        );
        assert_eq!((row.content_score, row.final_score), (Some(3.0), Some(0.0)));
    }

    #[test]
    fn a_row_without_a_local_grade_has_no_scores() {
        let row = submission_row(
            &sub(json!({"user_id": 10})),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(row.name, "10");
        assert_eq!((row.content_score, row.final_score), (None, None));
    }
}
