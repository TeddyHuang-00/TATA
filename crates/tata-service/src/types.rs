//! Request and response types. Every type is plain data with a JSON schema,
//! so the CLI can print it and the MCP server can describe it to agents.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Identifies an imported assignment.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
pub struct AssignmentKey {
    /// Canvas course id.
    pub course_id: u64,
    /// Canvas assignment id.
    pub assignment_id: u64,
}

impl std::str::FromStr for AssignmentKey {
    type Err = String;

    /// Parses `course/assignment`, e.g. `12345/67890`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (c, a) = s
            .split_once('/')
            .ok_or_else(|| format!("expected <course id>/<assignment id>, got '{s}'"))?;
        Ok(Self {
            course_id: c
                .trim()
                .parse()
                .map_err(|_| format!("bad course id '{c}'"))?,
            assignment_id: a
                .trim()
                .parse()
                .map_err(|_| format!("bad assignment id '{a}'"))?,
        })
    }
}

impl std::fmt::Display for AssignmentKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.course_id, self.assignment_id)
    }
}

/// Overview of the workspace.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct WorkspaceStatus {
    pub root: String,
    /// Canvas address from tata.toml, if set.
    pub canvas_url: Option<String>,
    /// Whether a Canvas token is available (the token itself is never shown).
    pub canvas_token_set: bool,
    /// Where the Canvas token comes from: `keyring` or `environment`
    /// (`None` when it is missing).
    #[serde(default)]
    pub canvas_token_source: Option<String>,
    pub providers: Vec<String>,
    pub rubrics: Vec<String>,
    pub prompts: Vec<String>,
    pub courses: Vec<CourseInfo>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CourseInfo {
    pub id: u64,
    pub name: String,
    pub assignments: Vec<AssignmentInfo>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct AssignmentInfo {
    pub key: AssignmentKey,
    pub name: String,
    /// Where students' work comes from.
    #[serde(default)]
    pub source: WorkSource,
}

/// Where an assignment's work comes from on Canvas.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkSource {
    /// Files, text, or a URL handed in on the assignment.
    #[default]
    Assignment,
    /// Posts in a discussion topic.
    Discussion { topic_id: u64 },
    /// Posts in an ungraded discussion topic with no Canvas assignment: read
    /// and graded here, never published.
    Topic { topic_id: u64 },
    /// A quiz: classic when `quiz_id` is set, New Quizzes otherwise.
    Quiz {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quiz_id: Option<u64>,
    },
}

impl WorkSource {
    /// One word for the kind, as the front ends show it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Assignment => "assignment",
            Self::Discussion { .. } => "discussion",
            Self::Topic { .. } => "ungraded topic",
            Self::Quiz { .. } => "quiz",
        }
    }

    /// What `assignment` collects, telling an ungraded topic apart.
    pub fn of(assignment: &tata_core::workspace::Assignment) -> Self {
        match assignment.source {
            tata_core::workspace::Source::Discussion { topic_id } if assignment.standalone => {
                Self::Topic { topic_id }
            }
            other => other.into(),
        }
    }
}

impl From<tata_core::workspace::Source> for WorkSource {
    fn from(source: tata_core::workspace::Source) -> Self {
        use tata_core::workspace::Source;
        match source {
            Source::Submission => Self::Assignment,
            Source::Discussion { topic_id } => Self::Discussion { topic_id },
            Source::Quiz { quiz_id } => Self::Quiz { quiz_id },
        }
    }
}

impl From<WorkSource> for tata_core::workspace::Source {
    fn from(source: WorkSource) -> Self {
        match source {
            WorkSource::Assignment => Self::Submission,
            WorkSource::Discussion { topic_id } | WorkSource::Topic { topic_id } => {
                Self::Discussion { topic_id }
            }
            WorkSource::Quiz { quiz_id } => Self::Quiz { quiz_id },
        }
    }
}

impl From<tata_canvas::models::AssignmentKind> for WorkSource {
    fn from(kind: tata_canvas::models::AssignmentKind) -> Self {
        use tata_canvas::models::AssignmentKind;
        match kind {
            AssignmentKind::Submission => Self::Assignment,
            AssignmentKind::Discussion { topic_id } => Self::Discussion { topic_id },
            AssignmentKind::Quiz { quiz_id } => Self::Quiz {
                quiz_id: Some(quiz_id),
            },
            AssignmentKind::NewQuiz => Self::Quiz { quiz_id: None },
        }
    }
}

/// A course as Canvas lists it.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CanvasCourse {
    pub id: u64,
    pub name: String,
    /// True when you are a TA, teacher, or designer in it.
    pub teaching: bool,
}

/// An assignment as Canvas lists it.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CanvasAssignment {
    pub id: u64,
    pub name: String,
    pub due_at: Option<String>,
    pub points_possible: Option<f64>,
    /// Already imported into this workspace.
    pub imported: bool,
    /// What students hand in.
    #[serde(default)]
    pub source: WorkSource,
}

/// A discussion topic as Canvas lists it.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CanvasDiscussion {
    pub id: u64,
    pub title: String,
    /// The assignment that grades it, for a graded discussion.
    pub assignment_id: Option<u64>,
    /// Each group discusses in its own copy.
    pub group: bool,
    pub published: bool,
    /// Assignments in this workspace whose work is this topic's posts.
    pub used_by: Vec<AssignmentKey>,
}

/// What importing a quiz report found.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuizImport {
    pub key: AssignmentKey,
    /// The questions in order, with how many variants each has.
    pub questions: Vec<QuizQuestion>,
    /// Students whose answers were saved.
    pub students: usize,
    /// Answers left blank, across all students.
    pub blank_answers: usize,
}

/// One quiz question across the class.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuestionReview {
    pub key: AssignmentKey,
    pub label: String,
    /// Every question of the quiz, in order, to move between them.
    pub labels: Vec<String>,
    /// The versions students were given (bank items); one for a fixed question.
    pub versions: Vec<QuestionVersion>,
    /// The reference answer written for the question (every version).
    #[serde(default)]
    pub reference: String,
    /// The rubric's criteria for this question; empty when none name it.
    pub graded_by: Vec<String>,
    pub students: Vec<QuestionAnswer>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuestionVersion {
    pub item_id: String,
    /// As Markdown.
    pub prompt: String,
    /// The reference answer added for this version only.
    #[serde(default)]
    pub reference: String,
}

/// One student's answer to the question, with their grade on it.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuestionAnswer {
    pub student_id: u64,
    pub name: String,
    /// The version they were given.
    pub item_id: String,
    /// As Markdown; `None` when they left it blank.
    pub answer: Option<String>,
    pub reviewed: bool,
    /// This question's criteria; empty until graded.
    pub criteria: Vec<CriterionGrade>,
}

/// One student's share of one quiz question.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuestionRow {
    pub student_id: u64,
    pub name: String,
    /// `Q1`, …
    pub question: String,
    /// The version (bank item, or the classic quiz's question id) they got.
    pub item_id: String,
    pub points: f64,
    pub max_points: f64,
    pub comment: String,
}

/// Sending per-question scores to a classic quiz.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct QuizPublishOptions {
    /// Send (false = dry run that writes nothing).
    #[serde(default)]
    pub confirm: bool,
    /// With `confirm`: the dry run's `plan_id`; refused if the plan changed.
    #[serde(default)]
    pub plan_id: Option<String>,
    /// Only this student.
    #[serde(default)]
    pub student: Option<u64>,
}

/// Per-question scores for a classic quiz, planned or sent.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuizPublishReport {
    pub key: AssignmentKey,
    pub dry_run: bool,
    /// Pass back with `confirm` to send exactly this.
    pub plan_id: String,
    /// Scores to send, already on the quiz's own scale.
    pub rows: Vec<QuestionRow>,
    /// Students whose scores would be sent.
    pub students: usize,
    /// Graded here but not sendable, with the reason.
    pub skipped: Vec<(String, String)>,
    /// Questions worth a different number of points on Canvas than in the
    /// rubric, whose scores are scaled to Canvas.
    pub scaled: Vec<String>,
    /// After a send: students whose scores Canvas took.
    pub sent: Option<usize>,
    /// After a send: students Canvas refused, with its answer.
    pub failed: Vec<(String, String)>,
}

/// A quiz's reference answers (`quiz/key.toml`).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuizKey {
    pub key: AssignmentKey,
    /// The key file, to edit.
    pub path: String,
    /// It was just written from the questions, with every answer blank.
    pub created: bool,
    /// Questions (and versions, as `Q1 (item id)`) with no answer yet; they
    /// are graded from the rubric alone.
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct QuizQuestion {
    /// `Q1`, `Q2`, …
    pub label: String,
    /// How many versions of it students saw (a bank gives several).
    pub variants: usize,
    /// Points, when the report says.
    pub points: Option<f64>,
}

/// How every student took part in a discussion.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Participation {
    pub key: AssignmentKey,
    /// The topic's title, once fetched.
    pub topic: Option<String>,
    /// What each student is asked for (`discussion.*` settings); zero means
    /// nothing is required.
    pub required_posts: u32,
    pub required_replies: u32,
    /// Words an entry needs to count.
    pub min_words: u32,
    /// Every student on the roster, by name; those who never posted have
    /// zeros.
    pub students: Vec<ParticipationRow>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct ParticipationRow {
    pub student_id: u64,
    pub name: String,
    /// Posts that start a thread.
    pub posts: u32,
    /// Replies to others (and in their own threads).
    pub replies: u32,
    /// Posts and replies long enough to count (`min_words`).
    pub counted_posts: u32,
    pub counted_replies: u32,
    /// Words in all their entries.
    pub words: u32,
    /// Entries written after their due date.
    pub late: u32,
    /// Replies classmates wrote to their entries.
    pub replies_received: u32,
    /// When they last wrote (RFC 3339).
    pub last_at: Option<String>,
    /// Whether the counted entries meet the requirements; `None` when
    /// nothing is required.
    pub meets: Option<bool>,
}

/// Narrows a course's Canvas assignments; absent fields match everything.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default)]
pub struct AssignmentFilter {
    /// A module: its id, or part of its name (e.g. `Module 15`).
    pub module: Option<String>,
    /// Part of the assignment's title, any case.
    pub search: Option<String>,
}

/// Grading configuration of an assignment, after layering.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct GradingSetup {
    pub rubric: Option<String>,
    /// The rubric attached on Canvas (as of the last fetch) and what TATA
    /// suggests doing with it.
    #[serde(default)]
    pub canvas_rubric: Option<CanvasRubricInfo>,
    pub provider: Option<String>,
    pub prompts: Vec<String>,
    pub max_parallel: u32,
    pub visual_evaluation: bool,
    /// What must still be chosen before grading (e.g. "rubric").
    pub missing: Vec<String>,
}

/// A rubric attached to the assignment on Canvas.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CanvasRubricInfo {
    pub id: u64,
    pub title: String,
    pub points: f64,
    /// Criterion names with their points, as on Canvas.
    pub criteria: Vec<(String, f64)>,
    /// Criteria with no description and no level descriptions on Canvas: the
    /// model needs notes for them.
    pub without_notes: Vec<String>,
    /// The library rubric linked to it, if any.
    pub linked_to: Option<String>,
    /// What TATA suggests.
    pub suggestion: RubricSuggestion,
}

/// What to do about a rubric on Canvas.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RubricSuggestion {
    /// Already linked to the rubric this assignment grades with.
    None,
    /// Grade with the Canvas rubric: import it (and fill missing notes).
    Import,
    /// The assignment's rubric already matches it: link the two.
    Link,
}

/// One difference between a rubric now and when it was last synced.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricChange {
    pub criterion: String,
    pub what: String,
    /// Changes scores (points, levels, criteria), not just wording.
    pub structural: bool,
}

/// Where a linked rubric stands against Canvas.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncState {
    /// The assignment's rubric is not linked to a Canvas rubric.
    NotLinked,
    InSync,
    /// Canvas changed since the last sync: pull.
    CanvasChanged,
    /// The local rubric changed since the last sync: push.
    LocalChanged,
    /// Both changed: choose one side.
    BothChanged,
}

/// A linked rubric compared with Canvas and with the last sync.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricSync {
    pub state: SyncState,
    pub library_rubric: Option<String>,
    pub canvas_rubric: Option<u64>,
    /// `canvas` (imported) or `tata` (made in TATA).
    pub owner: Option<String>,
    pub canvas_changes: Vec<RubricChange>,
    pub local_changes: Vec<RubricChange>,
    /// Whether descriptions are shared with Canvas
    /// (`publish.sync_descriptions`).
    pub shares_descriptions: bool,
    /// Other assignments grading with the same library rubric, which a pull
    /// changes too.
    pub also_used_by: Vec<String>,
}

/// What a push to Canvas did.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricPush {
    /// The Canvas rubric the assignment uses now.
    pub canvas_rubric: u64,
    /// True when a new rubric was made (structural changes), false when the
    /// rubric was edited in place.
    pub created: bool,
    pub changes: Vec<RubricChange>,
    pub notes: Vec<String>,
}

/// Importing a Canvas rubric into the library.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct ImportRubricOptions {
    /// Library name; defaults to the Canvas title (made unique).
    #[serde(default)]
    pub save_as: Option<String>,
    /// Leave criteria without notes as they are instead of having the
    /// assignment's model write them.
    #[serde(default)]
    pub no_fill: bool,
}

/// What an import did.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricImport {
    pub saved_as: String,
    pub rubric: RubricView,
    /// Criteria the model wrote notes for.
    pub filled: Vec<String>,
    /// Criteria still without notes (no model chosen, or `no_fill`).
    pub without_notes: Vec<String>,
    /// What was adjusted to make it gradable.
    pub notes: Vec<String>,
}

/// A model to add (or replace) in the library.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct NewModel {
    /// Library name, e.g. `deepseek`.
    pub name: String,
    /// A preset id (see the presets list): fills in the address and the
    /// output mode the catalog knows for this model.
    #[serde(default)]
    pub preset: Option<String>,
    /// The server's OpenAI-compatible address, when no preset is given.
    #[serde(default)]
    pub base_url: Option<String>,
    /// The model id the server knows it by.
    pub model: String,
    /// `tool_call`, `json_schema`, or `json`; the catalog's choice, else
    /// `tool_call`.
    #[serde(default)]
    pub mode: Option<String>,
    /// An environment variable holding the key (saved as `${VAR}`). Keys
    /// themselves go in the keyring (`tata secret set`, or the app).
    #[serde(default)]
    pub key_env: Option<String>,
    #[serde(default)]
    pub temperature: Option<f64>,
}

/// A model in the library, without its key.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ModelView {
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub mode: String,
    /// Where its key comes from: `keyring`, `${VAR}`, or none.
    pub key: Option<String>,
}

/// A library prompt.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PromptView {
    pub name: String,
    /// Markdown sent to the model before every submission.
    pub text: String,
}

/// Which settings file to read or change.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "level", rename_all = "snake_case")]
pub enum SettingsLevel {
    /// `tata.toml`: defaults for every course.
    Workspace,
    /// `course.toml`: defaults for one course's assignments.
    Course { course_id: u64 },
    /// `assignment.toml`.
    Assignment { course_id: u64, assignment_id: u64 },
}

/// Settings in effect at one level, and which of them that level sets.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SettingsView {
    pub level: SettingsLevel,
    /// Every section with the values in effect here (levels above applied).
    pub effective: serde_json::Value,
    /// `section.key` names set in this level's own file; everything else is
    /// inherited.
    pub set_here: Vec<String>,
    /// Out-of-range or inconsistent values, as `section.key: message`.
    pub issues: Vec<String>,
}

/// Changes to an assignment's grading settings; absent fields stay as they are.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct SettingsPatch {
    /// Library rubric name.
    pub rubric: Option<String>,
    /// Library provider name.
    pub provider: Option<String>,
    /// Library prompt names, concatenated in order.
    pub prompts: Option<Vec<String>>,
    /// Submissions graded at the same time (1–64).
    pub max_parallel: Option<u32>,
    /// Send page images and figures to a vision model.
    pub visual_evaluation: Option<bool>,
}

/// State of one stage for one student.
#[derive(Clone, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StageState {
    /// Never run.
    Pending,
    Done {
        /// Recoverable problems, e.g. scanned PDF pages.
        #[serde(skip_serializing_if = "Vec::is_empty", default)]
        warnings: Vec<String>,
    },
    Failed {
        error: String,
    },
}

/// One student's row in an assignment overview.
#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StudentStatus {
    pub student_id: u64,
    pub name: String,
    pub submitted: bool,
    pub late: bool,
    pub missing: bool,
    pub converted: StageState,
    pub graded: StageState,
    /// Points with overrides applied, once graded.
    pub score: Option<f64>,
    pub max_score: Option<f64>,
    /// Criteria changed by hand, and through which front end.
    pub edited: Vec<EditInfo>,
    /// The TA looked at this grade and marked it reviewed.
    #[serde(default)]
    pub reviewed: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct EditInfo {
    pub criterion: String,
    /// `gui`, `cli`, or `mcp`.
    pub source: String,
    /// Unix seconds.
    pub updated_at: i64,
}

/// Everything about one assignment.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct AssignmentStatus {
    pub key: AssignmentKey,
    pub name: String,
    /// Where students' work comes from.
    #[serde(default)]
    pub source: WorkSource,
    pub grading: GradingSetup,
    /// Front end currently running this assignment, if any.
    pub running_in: Option<String>,
    /// Whether new grades stay hidden until someone posts them (the grade
    /// posting policy is Manual);
    /// `None` until read from Canvas with [`Service::grades_hidden`].
    #[serde(default)]
    pub grades_hidden: Option<bool>,
    pub students: Vec<StudentStatus>,
}

/// How far one assignment of a course has come.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct AssignmentProgress {
    pub key: AssignmentKey,
    pub name: String,
    /// Library rubric it is graded with, once chosen.
    pub rubric: Option<String>,
    /// Students known from Canvas (0 before the first fetch).
    pub students: usize,
    pub submitted: usize,
    /// Students with a score under the current rubric.
    pub graded: usize,
    /// Students whose conversion or grading failed.
    pub failed: usize,
    /// Grades the TA marked reviewed.
    pub reviewed: usize,
    /// Students whose grade was sent to Canvas, now or in an earlier run.
    pub sent: usize,
    /// Mean score, and what it is out of.
    pub mean: Option<f64>,
    pub max_score: Option<f64>,
}

/// Every assignment of a course and how far it has come.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct CourseProgress {
    pub course_id: u64,
    pub name: String,
    pub assignments: Vec<AssignmentProgress>,
}

/// A converted submission.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubmissionView {
    pub student_id: u64,
    pub name: String,
    /// The submission as Markdown (what the model is shown).
    pub markdown: String,
    /// Original files under raw/.
    pub files: Vec<String>,
    /// Extracted figures and page images.
    pub images: Vec<String>,
}

/// One criterion of a grade, with the model's verdict and any TA edit.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CriterionGrade {
    /// Id used for overrides.
    pub criterion: String,
    pub name: String,
    pub description: String,
    /// Allowed ratings, highest first.
    pub levels: Vec<String>,
    /// Rating in effect (the override if any).
    pub rating: String,
    pub model_rating: String,
    pub feedback: Option<String>,
    pub model_feedback: Option<String>,
    pub model_reasoning: Option<String>,
    /// For a criterion that rates items one by one: how their ratings
    /// combine ("mean of the best 2 replies") and each item's rating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub each: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ItemGrade>,
    pub points: f64,
    pub max_points: f64,
    pub edit: Option<EditInfo>,
}

/// One item's rating under a criterion that rates items one by one.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ItemGrade {
    pub item: String,
    pub rating: String,
}

/// A student's grade in full.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct GradeView {
    pub student_id: u64,
    pub name: String,
    pub total: f64,
    pub max: f64,
    /// The TA looked at this grade and marked it reviewed.
    #[serde(default)]
    pub reviewed: bool,
    pub criteria: Vec<CriterionGrade>,
}

/// One student's submission status on Canvas, with TATA's local grade.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubmissionRow {
    pub student_id: u64,
    pub name: String,
    pub submitted_at: Option<String>,
    /// `none`, `late`, `missing`, `extended`, or `excused`.
    pub status: String,
    /// Late seconds Canvas counts (0 when on time).
    pub seconds_late: i64,
    /// Points Canvas deducts for lateness.
    pub points_deducted: f64,
    /// The student's local grade mapped to the entries publish would post
    /// (TA edits applied), before the late deduction. `None` when Canvas's
    /// points or a rubric are unknown, so the column never mixes scales.
    pub content_score: Option<f64>,
    /// `content_score` minus the deduction, never below zero.
    pub final_score: Option<f64>,
    /// Canvas has a submission, but nothing of it is here (no downloaded or
    /// converted files, no grade): run fetch.
    #[serde(default)]
    pub not_fetched: bool,
}

/// A status write: the student's row before and after.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubmissionStatusChange {
    pub key: AssignmentKey,
    pub student_id: u64,
    pub before: SubmissionRow,
    pub after: SubmissionRow,
}

/// One status to set: `none`, `late` (optionally with `days`), `missing`,
/// `extended`, or `excused`.
#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub struct StatusRequest {
    pub student_id: u64,
    pub status: String,
    /// Days late; only with `late`.
    #[serde(default)]
    pub days: Option<f64>,
}

/// A status change not sent yet: the row now and what was asked.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StatusPreview {
    pub before: SubmissionRow,
    pub request: StatusRequest,
}

/// Several status changes, previewed or sent.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StatusBatch {
    pub key: AssignmentKey,
    /// True when nothing was sent.
    pub dry_run: bool,
    /// Every request with the student's current row.
    pub previews: Vec<StatusPreview>,
    /// What Canvas shows after each write (empty on a dry run).
    pub changes: Vec<SubmissionStatusChange>,
}

/// One line of `logs/submission_changes.jsonl`.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SubmissionChangeLine {
    /// Unix seconds.
    pub at: i64,
    /// Front end that wrote: `gui`, `cli`, or `mcp`.
    pub source: String,
    pub student_id: u64,
    /// `status`, `seconds_late`, or `points_deducted`.
    pub field: String,
    pub old: serde_json::Value,
    pub new: serde_json::Value,
}

/// A TA correction. `rating`/`feedback` replace the model's; send
/// `clear: true` to restore the model's verdict for this criterion.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
pub struct OverrideRequest {
    pub criterion: String,
    pub rating: Option<String>,
    pub feedback: Option<String>,
    #[serde(default)]
    pub clear: bool,
}

/// A rubric and whether it is valid.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricView {
    pub name: String,
    /// The TOML text.
    pub toml: String,
    pub max_points: f64,
    pub criteria: Vec<RubricCriterion>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricCriterion {
    pub id: String,
    pub name: String,
    pub description: String,
    pub points: f64,
    /// binary, ternary, likert, or levels (the criterion's own).
    pub scale: String,
    /// standard, strict, round up, half up, or custom.
    pub grading: String,
    /// Every level with the points it earns, highest first.
    #[serde(default)]
    pub levels: Vec<(String, f64)>,
}

/// Pipeline stages.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StageName {
    Fetch,
    Convert,
    Grade,
    Score,
}

impl From<StageName> for tata_pipeline::Stage {
    fn from(s: StageName) -> Self {
        match s {
            StageName::Fetch => Self::Fetch,
            StageName::Convert => Self::Convert,
            StageName::Grade => Self::Grade,
            StageName::Score => Self::Score,
        }
    }
}

impl From<tata_pipeline::Stage> for StageName {
    fn from(s: tata_pipeline::Stage) -> Self {
        match s {
            tata_pipeline::Stage::Fetch => Self::Fetch,
            tata_pipeline::Stage::Convert => Self::Convert,
            tata_pipeline::Stage::Grade => Self::Grade,
            tata_pipeline::Stage::Score => Self::Score,
        }
    }
}

/// Counts for one finished stage.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StageSummary {
    pub stage: StageName,
    pub done: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub failed: usize,
    pub cancelled: bool,
}

/// Which grades a run should redo.
#[derive(Clone, Debug, Default, Deserialize, JsonSchema, Serialize)]
#[serde(default)]
pub struct RunOptions {
    /// Re-grade every student even when inputs are unchanged.
    pub force: bool,
    /// Re-grade only this student (never cached).
    pub student: Option<u64>,
    /// Re-grade only these students (never cached), with `student`.
    pub students: Vec<u64>,
    /// Grade only students without a successful grade yet (first-time
    /// grading), whatever their input hashes say; with `student(s)`, only
    /// those of them.
    pub unscored: bool,
}

impl RunOptions {
    /// Every student named, in order, without repeats.
    #[must_use]
    pub fn named_students(&self) -> Vec<u64> {
        let mut out: Vec<u64> = Vec::new();
        for id in self.student.iter().chain(&self.students) {
            if !out.contains(id) {
                out.push(*id);
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Running,
    Finished,
    Cancelled,
    Failed,
}

/// Progress of a background run.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct JobStatus {
    pub job_id: u64,
    pub key: AssignmentKey,
    pub state: JobState,
    /// Stage in progress.
    pub stage: Option<StageName>,
    pub done: usize,
    pub total: usize,
    pub finished_stages: Vec<StageSummary>,
    /// Students that failed so far, with the reason.
    pub failures: Vec<StudentFailure>,
    pub notices: Vec<String>,
    /// Why the run stopped, when it failed.
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StudentFailure {
    pub stage: StageName,
    pub student_id: u64,
    pub error: String,
}

/// One pair of students whose submissions overlap.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SimilarPair {
    pub student_a: u64,
    pub name_a: String,
    pub student_b: u64,
    pub name_b: String,
    /// Headline similarity in percent (0–100).
    pub score: f64,
    /// Percent of each side's code found in the other, when there was enough
    /// code.
    pub code: Option<(f64, f64)>,
    /// Percent of each side's prose found in the other, when there was enough
    /// prose.
    pub text: Option<(f64, f64)>,
}

/// Similarity results for an assignment.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct SimilarityReport {
    pub key: AssignmentKey,
    /// Unix seconds of the last check; `None` if never checked.
    pub computed_at: Option<i64>,
    /// Pairs at or above this percentage are listed.
    pub threshold: f64,
    /// File name of the starter template whose contents never count.
    pub template: Option<String>,
    pub pairs: Vec<SimilarPair>,
}

/// One side of a side-by-side comparison.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CompareSide {
    pub student_id: u64,
    pub name: String,
    pub markdown: String,
    /// Byte ranges of `markdown` that also appear in the other submission.
    pub matches: Vec<(usize, usize)>,
}

/// Two submissions with their shared passages marked.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PairComparison {
    pub score: f64,
    pub a: CompareSide,
    pub b: CompareSide,
}

/// One assignment's contribution to a repeat-overlap finding.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RepeatEvidence {
    pub assignment_id: u64,
    pub assignment: String,
    /// Similarity in that assignment, percent.
    pub similarity: f64,
    /// How unusual that was within the assignment (z-score).
    pub z: f64,
}

/// A pair of students who overlap unusually across assignments.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RepeatPair {
    pub student_a: u64,
    pub name_a: String,
    pub student_b: u64,
    pub name_b: String,
    /// Stouffer-combined z-score across shared assignments.
    pub combined_z: f64,
    pub p_value: f64,
    /// Below the course's pairwise alpha.
    pub flagged: bool,
    pub evidence: Vec<RepeatEvidence>,
}

/// A student whose best match is unusually high across assignments.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RepeatStudent {
    pub student_id: u64,
    pub name: String,
    pub combined_z: f64,
    pub p_value: f64,
    pub flagged: bool,
    /// Per assignment: best similarity (percent), z-score, and with whom.
    pub evidence: Vec<RepeatEvidence>,
}

/// Repeat overlap across all checked assignments of a course.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CourseSimilarity {
    pub course_id: u64,
    /// Assignments with similarity results (unchecked ones are skipped).
    pub assignments: Vec<AssignmentInfo>,
    /// Flagged pairs, then the most suspicious others (at most 20 in total
    /// unflagged).
    pub pairs: Vec<RepeatPair>,
    pub students: Vec<RepeatStudent>,
    /// Assignments left out, and why.
    #[serde(default)]
    pub unchecked: Vec<UncheckedAssignment>,
}

/// An assignment without similarity results.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct UncheckedAssignment {
    pub key: AssignmentKey,
    pub name: String,
    /// "not checked yet", or why checking failed.
    pub reason: String,
}

/// A criterion as students will see it on Canvas.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PublishedCriterion {
    pub name: String,
    pub points: f64,
    /// (label shown to students, points), best first.
    pub ratings: Vec<(String, f64)>,
}

/// One student's grade in a publish plan.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PublishRow {
    pub student_id: u64,
    pub name: String,
    /// Score that will be posted, in Canvas points.
    pub score: f64,
    /// Score Canvas has now, if any.
    pub current: Option<f64>,
    /// Whether sending changes this row on Canvas (score, a criterion's
    /// points or comment, or the rubric attached to it).
    pub changes: bool,
}

/// What publishing did (only when confirmed or verifying).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PublishOutcome {
    /// The Canvas rubric used, or `None` when the run posted scores only.
    pub rubric_id: Option<u64>,
    pub created_rubric: bool,
    /// Number of students posted.
    pub posted: usize,
    /// Student ids posted.
    pub posted_ids: Vec<u64>,
    /// Number of students already matching the plan; nothing was sent.
    pub unchanged: usize,
    /// Student ids already matching the plan; nothing was sent.
    pub unchanged_ids: Vec<u64>,
    pub marked_missing: usize,
    /// True when Canvas was re-read and matched the plan; false when nothing
    /// was sent (an empty plan), so nothing could be verified.
    pub verified: bool,
    /// Student ids that still differ when Canvas is re-read; empty with
    /// `verified` means Canvas matched.
    pub failed: Vec<u64>,
    /// Rows students can see now (Canvas set `posted_at`): of the rows
    /// posted by a send, or of every planned row when verifying. After a
    /// send without `allow_unmuted` any id here means grades reached
    /// students before review.
    #[serde(default)]
    pub visible_ids: Vec<u64>,
    /// Rows posted by a send that students still cannot see; a teacher
    /// releases them in Canvas after review.
    #[serde(default)]
    pub hidden: usize,
    /// Rows that differ when Canvas is re-read afterwards; empty with
    /// `verified` means Canvas matched.
    pub mismatches: Vec<String>,
}

impl PublishOutcome {
    /// A confirmed publish with nothing to send.
    pub const fn nothing(rubric_id: Option<u64>) -> Self {
        Self {
            rubric_id,
            created_rubric: false,
            posted: 0,
            posted_ids: Vec::new(),
            unchanged: 0,
            unchanged_ids: Vec::new(),
            marked_missing: 0,
            verified: false,
            failed: Vec::new(),
            visible_ids: Vec::new(),
            hidden: 0,
            mismatches: Vec::new(),
        }
    }
}

/// What [`Service::publish_grades`] should do.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent publishing switches, not a state machine"
)]
#[derive(Clone, Debug, Default, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
pub struct PublishOptions {
    /// Send the grades (false = dry run that writes nothing).
    #[serde(default)]
    pub confirm: bool,
    /// Only read Canvas and report differences.
    #[serde(default)]
    pub verify_only: bool,
    /// Only act on rows Canvas has not graded yet.
    #[serde(default, alias = "missing_only")]
    pub ungraded_only: bool,
    /// Only act on this student.
    #[serde(default)]
    pub student: Option<u64>,
    /// Post total scores only: never require, check, or create a Canvas
    /// rubric.
    #[serde(default)]
    pub no_rubric: bool,
    /// Post even over placeholder scores and grades someone entered on Canvas
    /// by hand.
    #[serde(default)]
    pub overwrite: bool,
    /// Leave students who never submitted as they are, instead of marking
    /// those past their due date missing.
    #[serde(default)]
    pub no_mark_missing: bool,
    /// Attach this assignment's rubric in place of a mismatched one on
    /// Canvas (the old rubric stays in the course).
    #[serde(default)]
    pub replace_rubric: bool,
    /// With `confirm`: send even though students see the grades at once
    /// (automatic posting, or a grade already posted). Without it such a
    /// send is refused.
    #[serde(default)]
    pub allow_unmuted: bool,
    /// Post a total to a quiz's assignment. Canvas scores a quiz from its
    /// questions, so grading a question there later replaces what is sent;
    /// without this a quiz's send is refused.
    #[serde(default)]
    pub quiz_total: bool,
    /// With `confirm`: the `plan_id` of the dry run that was reviewed. The
    /// send is refused if the plan has changed since.
    #[serde(default)]
    pub plan_id: Option<String>,
}

/// Who can see an assignment's grades on Canvas: what to change.
#[derive(Clone, Copy, Debug, Deserialize, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GradeAccess {
    /// Grades entered from now on wait until they are released (the grade
    /// posting policy becomes Manual).
    Hold,
    /// Grades students can already see are hidden again.
    Hide,
    /// Every graded student's grade is shown to them.
    Release,
}

/// What changing who can see the grades did.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct GradeAccessReport {
    pub key: AssignmentKey,
    pub access: GradeAccess,
    /// What changed, in a sentence.
    pub message: String,
}

/// A student whose Canvas grade was entered by hand, not by TATA.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct HandGradedRow {
    pub student_id: u64,
    pub name: String,
    /// The score on Canvas now.
    pub canvas: f64,
    /// What TATA would post with `overwrite`.
    pub planned: f64,
}

/// A student whose Canvas score belongs to a submission Canvas does not count
/// as graded: an automatic 0, or a score left from before a resubmission.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct PlaceholderRow {
    pub student_id: u64,
    pub name: String,
    /// The score on Canvas now.
    pub canvas: f64,
    /// What TATA would post with `overwrite`.
    pub planned: f64,
}

/// A student who submitted on Canvas and has no local grade.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct UngradedSubmitterRow {
    pub student_id: u64,
    /// The roster name, else Canvas's, else the student id.
    pub name: String,
    pub submitted_at: String,
}

/// A publish plan, and its outcome when it was confirmed.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
#[allow(clippy::struct_excessive_bools, reason = "independent facts")]
pub struct PublishReport {
    pub key: AssignmentKey,
    /// True when nothing was sent to Canvas.
    pub dry_run: bool,
    /// Identifies exactly what this plan sends; pass it back to send it.
    #[serde(default)]
    pub plan_id: String,
    pub points_possible: f64,
    /// Rubric already on Canvas (reused), or `None` if one will be created.
    pub existing_rubric: Option<u64>,
    /// Scores only: no Canvas rubric is read, created, or verified.
    pub no_rubric: bool,
    /// How the attached Canvas rubric differs from this one; sending needs
    /// `replace_rubric` or `no_rubric` while this is set.
    #[serde(default)]
    pub rubric_mismatch: Option<String>,
    /// The mismatched Canvas rubric a new one replaces on send.
    #[serde(default)]
    pub replaces_rubric: Option<u64>,
    /// A Canvas rubric another assignment already uses, attached on send
    /// instead of creating a copy.
    #[serde(default)]
    pub reuses_rubric: Option<u64>,
    pub criteria: Vec<PublishedCriterion>,
    pub grades: Vec<PublishRow>,
    /// Graded here but not postable, with the reason.
    pub skipped: Vec<(String, String)>,
    /// Graded on Canvas by hand; left alone unless `overwrite`.
    #[serde(default)]
    pub hand_graded: Vec<HandGradedRow>,
    /// Canvas shows a score for a submission it does not count as graded
    /// (often a 0); left alone unless `overwrite`.
    #[serde(default)]
    pub placeholders: Vec<PlaceholderRow>,
    /// Submitted on Canvas with no local grade. A confirmed send is refused
    /// while any remain; with `student`, only that student counts.
    #[serde(default)]
    pub ungraded_submitters: Vec<UngradedSubmitterRow>,
    /// Rows with `--ungraded-only` skipped because Canvas already graded them.
    pub already_graded: usize,
    /// Non-submitters to be marked missing so Canvas's missing policy applies.
    pub mark_missing: Vec<String>,
    /// Non-submitters not marked missing, with the reason (not due yet, no
    /// due date, or missing marks turned off).
    #[serde(default)]
    pub not_marked: Vec<(String, String)>,
    /// Students with an existing late deduction on Canvas (kept on re-post).
    pub late_deductions: Vec<String>,
    /// New grades stay hidden until a teacher posts them: the grade posting
    /// policy is Manual. False when grades post automatically or Canvas did
    /// not say.
    #[serde(default)]
    pub grades_hidden: bool,
    /// Rows this plan changes whose grade students can already see, so a
    /// change shows at once (hide the assignment's grades first).
    #[serde(default)]
    pub changes_visible: usize,
    /// Students with a grade on Canvas they cannot see yet: what releasing
    /// grades would show.
    #[serde(default)]
    pub held: usize,
    /// What stops this plan from being sent right now; a confirmed publish
    /// is refused while any remain.
    #[serde(default)]
    pub blockers: Vec<String>,
    /// Things worth knowing that do not stop a send.
    #[serde(default)]
    pub notes: Vec<String>,
    /// The assignment is a quiz: sending a total needs `quiz_total`.
    #[serde(default)]
    pub quiz: bool,
    pub outcome: Option<PublishOutcome>,
}

/// How the class did on one criterion.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct CriterionAnalysis {
    pub criterion: String,
    pub name: String,
    pub points: f64,
    pub mean_points: f64,
    /// Average as a percentage of the criterion's points.
    pub mean_percent: f64,
    /// Percent of students with full / zero credit.
    pub full_credit: f64,
    pub zero_credit: f64,
    /// How often each rating was given, highest level first.
    pub ratings: Vec<(String, usize)>,
}

/// Class-wide results for an assignment (TA edits included).
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct Analysis {
    pub key: AssignmentKey,
    /// Unix seconds when the numbers were computed.
    #[serde(default)]
    pub computed_at: i64,
    pub graded: usize,
    pub max_points: f64,
    pub mean: f64,
    pub median: f64,
    pub stdev: f64,
    pub lowest: f64,
    pub highest: f64,
    /// Students per grade band ("90-100", "80-89", …, "0-59").
    pub bands: Vec<(String, usize)>,
    pub criteria: Vec<CriterionAnalysis>,
    /// Students with at least one hand edit.
    pub edited: usize,
}

/// One student's exported effective grade.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct StudentExport {
    pub rubric: String,
    /// Effective grade: TA overrides applied, model verdicts kept.
    pub grade: GradeView,
}

/// Summary of a grade export.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct ExportManifest {
    pub key: AssignmentKey,
    pub rubric: String,
    /// Student JSON files written.
    pub students: usize,
    /// Graded students left out because their grade no longer fits the rubric.
    pub skipped: usize,
    /// A quiz graded per question: `quiz-questions.csv` was written too.
    #[serde(default)]
    pub quiz_questions: bool,
    /// Unix seconds.
    pub exported_at: i64,
}

/// A rubric drafted by the model from the assignment instructions.
#[derive(Clone, Debug, Deserialize, JsonSchema, Serialize)]
pub struct RubricDraft {
    /// Saved to the library under this name, when one was given.
    pub saved_as: Option<String>,
    /// Values the assignment leaves to students (graded as their choice).
    pub unstated: Vec<String>,
    pub rubric: RubricView,
}
