//! `tata mcp`: TATA's operations as MCP tools over stdio (local only).
//!
//! Each tool calls the same `tata-service` method as the CLI and the app, and
//! returns its typed response. Changes are recorded with source `mcp`.

// rmcp's tool macros generate async trait methods without awaits.
#![allow(clippy::unused_async_trait_impl)]

use rmcp::{
    Json, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{Implementation, ServerCapabilities, ServerConfig},
    schemars::{self, JsonSchema},
    tool, tool_handler, tool_router,
    transport::stdio,
};
use serde::{Deserialize, Serialize};
use tata_core::workspace::LibraryKind;
use tata_service::{
    Analysis, AssignmentInfo, AssignmentKey, AssignmentStatus, CanvasAssignment, CanvasCourse,
    CanvasRubricInfo, CourseProgress, CourseSimilarity, ExportManifest, GradeView, GradingSetup,
    ImportRubricOptions, JobStatus, ModelView, NewModel, OverrideRequest, PairComparison,
    PromptView, PublishOptions, PublishReport, RubricDraft, RubricImport, RubricPush, RubricSync,
    RubricView, RunOptions, Service, SettingsLevel, SettingsPatch, SettingsView, SimilarityReport,
    StageName, StatusBatch, StatusRequest, SubmissionChangeLine, SubmissionRow, SubmissionView,
    WorkspaceStatus,
};

const INSTRUCTIONS: &str = "TATA grades student submissions from Canvas with an LLM against a rubric.

Typical flow: workspace_status → (list_canvas_courses / list_canvas_assignments → import_assignment) \
→ get_grading_setup / set_grading_setup (rubric and provider must be chosen; when \
canvas_rubric suggests import, import_canvas_rubric grades with the instructor's Canvas rubric) → run_stages \
(returns a job; poll job_status until it is no longer running) → assignment_status → get_grade / \
get_submission → set_override to correct a criterion. Late work: list_submissions → \
set_submission_statuses (preview, then confirm=true). For academic integrity: check_similarity \
→ compare_pair to see the shared passages. To finish: publish_grades (dry run), review, then \
publish_grades with the same options, confirm=true, and the plan_id it returned.

Stages: fetch (download from Canvas), convert (to Markdown), grade (LLM), score (apply rubric + \
overrides). Stages skip students whose inputs are unchanged, so rerunning is cheap and resumes \
after interruptions. Grading with a local model can take minutes per student.

Assignments are identified by course_id + assignment_id (Canvas ids); students by student_id.
An assignment's source says what is graded: files handed in, a discussion topic's posts (each \
student's posts and replies, with what they answered quoted as context), or a quiz. Graded \
discussions are detected on import; list_canvas_discussions → link_discussion grades an \
assignment that collects nothing itself from a topic.

Rules the TA expects:
- Canvas writes (publish_grades, set_submission_statuses, push_rubric_to_canvas with confirm=true) \
need the TA's yes to that preview. A changed plan, other students, or other options need a new yes.
- Grades must stay hidden until the TA reviews them. Publish only when the dry run says \
visibility hidden (Canvas grade posting policy Manual); if not, ask the TA to set it in Canvas, \
or to hide grades already posted when a blocker names them. Use allow_unmuted, \
overwrite, or replace_rubric only when the TA asks.
- Never ask for the Canvas token or API keys; the TA runs `tata secret set` themselves.
- The model drafts and the TA decides: correct with set_override and a reason, report what you \
changed, and never mass-override toward a target.
- Prefer incremental runs (unscored, student_ids) over force.
The command `tata skill` prints the full agent guide.";

/// An imported assignment.
#[derive(Debug, Deserialize, JsonSchema)]
struct Target {
    /// Canvas course id.
    course_id: u64,
    /// Canvas assignment id.
    assignment_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema, Serialize)]
struct RenameParams {
    /// Canvas course id.
    course_id: u64,
    /// Canvas assignment id; omit to rename the course.
    assignment_id: Option<u64>,
    /// The new name.
    name: String,
}

impl Target {
    const fn key(&self) -> AssignmentKey {
        AssignmentKey {
            course_id: self.course_id,
            assignment_id: self.assignment_id,
        }
    }
}

#[allow(
    clippy::struct_field_names,
    reason = "field names are the tool's public contract"
)]
#[derive(Debug, Deserialize, JsonSchema)]
struct StudentTarget {
    course_id: u64,
    assignment_id: u64,
    /// Canvas user id of the student.
    student_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RemoveParams {
    /// Canvas course id.
    course_id: u64,
    /// Canvas assignment id; omit to remove the course and all its assignments.
    assignment_id: Option<u64>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Removed {
    /// Folder the files were moved to.
    moved_to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReviewParams {
    course_id: u64,
    assignment_id: u64,
    /// Canvas user id of the student.
    student_id: u64,
    /// `false` marks the grade not reviewed.
    reviewed: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CoursesParams {
    /// Include courses where you are not a TA or teacher.
    #[serde(default)]
    all: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CourseParams {
    course_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetupParams {
    course_id: u64,
    assignment_id: u64,
    #[serde(flatten)]
    patch: SettingsPatch,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RunParams {
    course_id: u64,
    assignment_id: u64,
    /// Stages to run in order; empty or absent means all four.
    #[serde(default)]
    stages: Vec<StageName>,
    /// Grade every student again, even when nothing changed.
    #[serde(default)]
    force: bool,
    /// Grade only this student again (implies not cached).
    student_id: Option<u64>,
    /// Grade only these students again (implies not cached).
    #[serde(default)]
    student_ids: Vec<u64>,
    /// Grade only students with no successful grade yet (first-time
    /// grading), whatever changed; with student ids, only those of them.
    #[serde(default)]
    unscored: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AssignmentsParams {
    course_id: u64,
    /// Only assignments in this module: its id, or part of its name.
    #[serde(default)]
    module: Option<String>,
    /// Only assignments whose title contains this (any case).
    #[serde(default)]
    search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GradeAccessParams {
    course_id: u64,
    assignment_id: u64,
    /// hold: grades entered from now on wait until released (posting policy
    /// Manual); hide: hide grades students can already see; release: show
    /// every graded student their grade.
    access: tata_service::GradeAccess,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuizPublishParams {
    course_id: u64,
    assignment_id: u64,
    /// Send; false (default) is a dry run.
    #[serde(default)]
    confirm: bool,
    /// The dry run's `plan_id`, required with confirm.
    #[serde(default)]
    plan_id: Option<String>,
    /// Only this student.
    #[serde(default)]
    student_id: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuestionParams {
    course_id: u64,
    assignment_id: u64,
    /// The question, as `Q1`.
    label: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuizAnswerParams {
    course_id: u64,
    assignment_id: u64,
    /// The question, as `Q1`.
    label: String,
    /// What a full answer covers; empty removes it.
    answer: String,
    /// Only for this version (bank item id); omit for every version.
    #[serde(default)]
    item_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct QuizReportParams {
    course_id: u64,
    assignment_id: u64,
    /// The exported CSV's path.
    path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ImportTopicParams {
    course_id: u64,
    topic_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[expect(clippy::struct_field_names, reason = "Canvas id names")]
struct ThreadParams {
    course_id: u64,
    assignment_id: u64,
    /// Mark this student's entries.
    #[serde(default)]
    student_id: Option<u64>,
}

/// A discussion as Markdown.
#[derive(Debug, JsonSchema, Serialize)]
struct ThreadText {
    markdown: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[expect(clippy::struct_field_names, reason = "Canvas id names")]
struct LinkDiscussionParams {
    course_id: u64,
    assignment_id: u64,
    /// The discussion topic whose posts are graded; omit to grade what
    /// students hand in on the assignment again.
    #[serde(default)]
    topic_id: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct JobParams {
    job_id: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct OverrideParams {
    course_id: u64,
    assignment_id: u64,
    student_id: u64,
    #[serde(flatten)]
    request: OverrideRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RubricName {
    /// Library rubric name (without .toml).
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct RubricText {
    /// Rubric TOML: [[criterion]] tables with name, desc, pts, rating, and
    /// optional grading.
    toml: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DraftParams {
    course_id: u64,
    assignment_id: u64,
    /// Save the draft to the library under this new name (never overwrites).
    save_as: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SaveRubricParams {
    name: String,
    toml: String,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent publishing switches, not a state machine"
)]
#[derive(Debug, Deserialize, JsonSchema)]
struct PublishParams {
    course_id: u64,
    assignment_id: u64,
    /// false (default): return the plan and send nothing. true: send the grades
    /// to Canvas.
    #[serde(default)]
    confirm: bool,
    /// Required with `confirm = true`: the `plan_id` from the dry run you
    /// reviewed. If anything changed since, nothing is sent and the error says
    /// what.
    plan_id: Option<String>,
    /// Only read Canvas and report how it differs from the plan; sends nothing.
    #[serde(default)]
    verify_only: bool,
    /// Only this student.
    student_id: Option<u64>,
    /// Only students Canvas has not graded yet.
    #[serde(default)]
    ungraded_only: bool,
    /// Post total scores only; never read, create, or check a Canvas rubric.
    #[serde(default)]
    no_rubric: bool,
    /// Attach this assignment's rubric in place of a mismatched one on Canvas.
    #[serde(default)]
    replace_rubric: bool,
    /// Also replace grades someone entered on Canvas by hand
    /// (`hand_graded` in the plan) and scores on submissions Canvas does not
    /// count as graded (`placeholders`).
    #[serde(default)]
    overwrite: bool,
    /// Leave students who never submitted as they are.
    #[serde(default)]
    no_mark_missing: bool,
    /// Post totals to a quiz's assignment. Canvas scores a quiz from its
    /// questions and replaces a total sent here when a question is graded
    /// there, so a quiz's send is refused without this; prefer
    /// `export_grades`' quiz-questions.csv. Only when the instructor asks.
    #[serde(default)]
    quiz_total: bool,
    /// Send even though students would see the grades immediately: the
    /// assignment posts grades automatically (`grades_hidden` false in the
    /// plan), or a changing grade is already posted. Only when the
    /// instructor explicitly asks for it; the right fix is a Manual grade
    /// posting policy (or hiding posted grades) in Canvas.
    #[serde(default)]
    allow_unmuted: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct TemplateParams {
    course_id: u64,
    assignment_id: u64,
    /// Path to the starter file (any format TATA converts: notebook,
    /// script, Word, PDF…); omit or null to remove the template.
    path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SimilarityParams {
    course_id: u64,
    assignment_id: u64,
    /// Lowest similarity to list, in percent; default is the assignment's
    /// threshold.
    min_percent: Option<f64>,
}

#[allow(
    clippy::struct_field_names,
    reason = "field names are the tool's public contract"
)]
#[derive(Debug, Deserialize, JsonSchema)]
struct PairParams {
    course_id: u64,
    assignment_id: u64,
    student_a: u64,
    student_b: u64,
}

/// A kind of library item.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Rubric,
    Prompt,
    /// A model connection (a provider file).
    Model,
}

impl Kind {
    const fn library(self) -> LibraryKind {
        match self {
            Self::Rubric => LibraryKind::Rubric,
            Self::Prompt => LibraryKind::Prompt,
            Self::Model => LibraryKind::Provider,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LibraryRename {
    kind: Kind,
    from: String,
    to: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LibraryItem {
    kind: Kind,
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ImportRubricParams {
    course_id: u64,
    assignment_id: u64,
    #[serde(flatten)]
    options: ImportRubricOptions,
}

#[derive(Debug, JsonSchema, Serialize)]
struct CanvasRubricAnswer {
    /// Absent when the assignment has no rubric on Canvas.
    rubric: Option<CanvasRubricInfo>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PullParams {
    course_id: u64,
    assignment_id: u64,
    /// Leave criteria new on Canvas without notes.
    #[serde(default)]
    no_fill: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PushParams {
    course_id: u64,
    assignment_id: u64,
    /// false (default): return the changes and send nothing. true: update
    /// Canvas.
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct AnalyzeParams {
    course_id: u64,
    assignment_id: u64,
    /// Also write `logs/meta_analysis.json` and `.md` (as `tata analyze` does).
    #[serde(default)]
    write: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PresetSearch {
    /// Only presets whose name or id contains this.
    #[serde(default)]
    search: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PresetId {
    preset: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ModelName {
    /// A model's library name.
    name: String,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Presets {
    presets: Vec<tata_service::Preset>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct CatalogModels {
    models: Vec<tata_service::ModelInfo>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct ServerModels {
    models: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PromptName {
    name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct PromptSave {
    name: String,
    /// Markdown sent to the model before every submission.
    text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LevelParams {
    /// Which settings file: the workspace, a course, or an assignment.
    level: SettingsLevel,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SetSettingParams {
    level: SettingsLevel,
    /// `section.key`, e.g. `plagiarism.display_threshold` or `publish.labels`.
    field: String,
    /// The new value; null removes it from this level so the level above
    /// applies.
    value: Option<serde_json::Value>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Submissions {
    submissions: Vec<SubmissionRow>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct StatusLog {
    changes: Vec<SubmissionChangeLine>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct StatusParams {
    course_id: u64,
    assignment_id: u64,
    /// One entry per student: status is none, late, missing, extended, or
    /// excused; days only with late.
    changes: Vec<StatusRequest>,
    /// false (default): show each student's current row and send nothing.
    #[serde(default)]
    confirm: bool,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Courses {
    courses: Vec<CanvasCourse>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Assignments {
    assignments: Vec<CanvasAssignment>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Discussions {
    discussions: Vec<tata_service::CanvasDiscussion>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Jobs {
    jobs: Vec<JobStatus>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct Validation {
    valid: bool,
    problems: Vec<String>,
}

type ToolResult<T> = Result<Json<T>, String>;

fn ok<T>(result: tata_service::Result<T>) -> ToolResult<T> {
    result.map(Json).map_err(|e| e.to_string())
}

#[derive(Clone)]
pub(crate) struct TataMcp {
    service: Service,
    tool_router: ToolRouter<Self>,
}

#[tool_router(router = tool_router)]
impl TataMcp {
    fn new(service: Service) -> Self {
        Self {
            service,
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "Workspace overview: Canvas connection, library rubrics/prompts/providers, imported courses and assignments.",
        annotations(read_only_hint = true)
    )]
    async fn workspace_status(&self) -> ToolResult<WorkspaceStatus> {
        ok(self.service.workspace_status())
    }

    #[tool(
        description = "List active Canvas courses (teaching courses unless all=true).",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn list_canvas_courses(
        &self,
        Parameters(p): Parameters<CoursesParams>,
    ) -> ToolResult<Courses> {
        ok(self
            .service
            .canvas_courses(p.all)
            .await
            .map(|courses| Courses { courses }))
    }

    #[tool(
        description = "List a Canvas course's assignments, marking those already imported. Optionally only one module's (module: id or part of its name) and/or those whose title contains search.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn list_canvas_assignments(
        &self,
        Parameters(p): Parameters<AssignmentsParams>,
    ) -> ToolResult<Assignments> {
        let filter = tata_service::AssignmentFilter {
            module: p.module,
            search: p.search,
        };
        ok(self
            .service
            .find_canvas_assignments(p.course_id, &filter)
            .await
            .map(|assignments| Assignments { assignments }))
    }

    #[tool(
        description = "List a Canvas course's discussion topics (announcements left out): whether each is graded (its assignment_id), a group discussion, published, and which imported assignments are graded from it (used_by).",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn list_canvas_discussions(
        &self,
        Parameters(p): Parameters<CourseParams>,
    ) -> ToolResult<Discussions> {
        ok(self
            .service
            .canvas_discussions(p.course_id)
            .await
            .map(|discussions| Discussions { discussions }))
    }

    #[tool(
        description = "Change who sees an assignment's grades on Canvas. hold: grades entered from now on stay hidden until released (run it before publishing when publish_grades says grades post automatically); hide: hide grades students can already see; release: show every graded student their grade. release and hide change what students see: only with the TA's go-ahead.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn set_grade_access(
        &self,
        Parameters(p): Parameters<GradeAccessParams>,
    ) -> ToolResult<tata_service::GradeAccessReport> {
        ok(self
            .service
            .set_grade_access(
                AssignmentKey {
                    course_id: p.course_id,
                    assignment_id: p.assignment_id,
                },
                p.access,
            )
            .await)
    }

    #[tool(
        description = "Send each student's per-question scores and comments to a CLASSIC Canvas quiz (Canvas then totals the attempt). Questions the rubric groups criteria for (question = \"Q1\") only; rubric points are scaled to Canvas's question points (`scaled`). Without confirm this is a dry run returning plan_id; with confirm and that plan_id it sends exactly that, and is refused if anything changed. Never confirm without the TA's go-ahead on the dry run. A New Quiz has no API for this: use export_grades' quiz-questions.csv.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn publish_quiz_questions(
        &self,
        Parameters(p): Parameters<QuizPublishParams>,
    ) -> ToolResult<tata_service::QuizPublishReport> {
        ok(self
            .service
            .publish_quiz_questions(
                AssignmentKey {
                    course_id: p.course_id,
                    assignment_id: p.assignment_id,
                },
                &tata_service::QuizPublishOptions {
                    confirm: p.confirm,
                    plan_id: p.plan_id,
                    student: p.student_id,
                },
            )
            .await)
    }

    #[tool(
        description = "One quiz question across the class, to check grading consistency: its versions (bank items), the prompt and answers as Markdown, the rubric criteria that grade it, and every student's answer (null when blank) with their ratings and feedback on those criteria. Change a grade with override_criterion.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn quiz_question(
        &self,
        Parameters(p): Parameters<QuestionParams>,
    ) -> ToolResult<tata_service::QuestionReview> {
        ok(self.service.question_review(
            AssignmentKey {
                course_id: p.course_id,
                assignment_id: p.assignment_id,
            },
            &p.label,
        ))
    }

    #[tool(
        description = "A quiz's reference answers (quiz/key.toml in the assignment): written with every question and version (bank item) left blank when there is none, then checked. `missing` lists questions with no answer yet; they are graded from the rubric alone. Edit the file to fill it in: a question's answer applies to all its versions, a version's answer is added for that version.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn quiz_key(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<tata_service::QuizKey> {
        ok(self.service.quiz_key(t.key()))
    }

    #[tool(
        description = "Write one quiz question's reference answer (what a full answer covers; the model treats it as one acceptable answer), or with item_id one version's. An empty answer removes it. Answers it changes are graded again on the next run. Returns which questions still have none.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn set_quiz_answer(
        &self,
        Parameters(p): Parameters<QuizAnswerParams>,
    ) -> ToolResult<tata_service::QuizKey> {
        ok(self.service.set_quiz_answer(
            AssignmentKey {
                course_id: p.course_id,
                assignment_id: p.assignment_id,
            },
            &p.label,
            p.item_id.as_deref(),
            &p.answer,
        ))
    }

    #[tool(
        description = "Save a quiz's questions and every student's answers from its Student Analysis CSV export (Canvas quiz → Reports), given as a path on this machine. Needed for New Quizzes; a classic quiz's answers are read by the fetch stage, so this is optional there. Questions drawn from a bank become variants of one question (Q1, Q2, …). Students missing from the report lose their saved answers. Then run convert, grade, and score; grading takes one question at a time.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn import_quiz_report(
        &self,
        Parameters(p): Parameters<QuizReportParams>,
    ) -> ToolResult<tata_service::QuizImport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self
            .service
            .import_quiz_report(key, std::path::Path::new(&p.path)))
    }

    #[tool(
        description = "Import a discussion topic that no Canvas assignment grades (an ungraded topic), under the topic's id as its assignment_id, to read participation and draft feedback. Nothing is ever published for it; operations that need a Canvas assignment refuse. A graded topic is imported through its assignment (import_assignment). Run fetch afterwards.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn import_topic(
        &self,
        Parameters(p): Parameters<ImportTopicParams>,
    ) -> ToolResult<AssignmentInfo> {
        ok(self.service.import_topic(p.course_id, p.topic_id).await)
    }

    #[tool(
        description = "Grade an imported assignment from a discussion topic's posts (topic_id), e.g. an assignment that collects nothing itself; omit topic_id to grade what students hand in on the assignment again. Graded discussions are detected on import and need no link. Run fetch afterwards.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn link_discussion(
        &self,
        Parameters(p): Parameters<LinkDiscussionParams>,
    ) -> ToolResult<AssignmentInfo> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.link_discussion(key, p.topic_id).await)
    }

    #[tool(
        description = "The whole discussion a discussion assignment grades, as Markdown, each reply under what it answers (from the last fetch). Give student_id to mark that student's entries. A student's own graded text is in their submission; this is for context.",
        annotations(read_only_hint = true)
    )]
    async fn discussion_thread(
        &self,
        Parameters(p): Parameters<ThreadParams>,
    ) -> ToolResult<ThreadText> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self
            .service
            .discussion_thread(key, p.student_id)
            .map(|markdown| ThreadText { markdown }))
    }

    #[tool(
        description = "How each student took part in a discussion assignment, from the last fetch: posts, replies, counted_posts/counted_replies (entries with at least min_words words), words, late entries, replies_received, and meets (whether they meet the discussion.required_posts/required_replies settings; null when none are set). Students who never posted are listed with zeros.",
        annotations(read_only_hint = true)
    )]
    async fn discussion_participation(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<tata_service::Participation> {
        ok(self.service.participation(t.key()))
    }

    #[tool(
        description = "Import a Canvas assignment (and its course) into the workspace.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn import_assignment(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<AssignmentInfo> {
        ok(self.service.import_assignment(t.key()).await)
    }

    #[tool(
        description = "Show an assignment's rubric, provider, prompts, and options, and what is still missing before grading.",
        annotations(read_only_hint = true)
    )]
    async fn get_grading_setup(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<GradingSetup> {
        ok(self.service.grading_setup(t.key()))
    }

    #[tool(
        description = "Change an assignment's rubric, provider, prompts, max_parallel, or visual_evaluation. Omitted fields stay unchanged; names must exist in the library.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_grading_setup(
        &self,
        Parameters(p): Parameters<SetupParams>,
    ) -> ToolResult<GradingSetup> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.set_grading_setup(key, &p.patch))
    }

    #[tool(
        description = "Rename a course (omit assignment_id) or an assignment, in TATA only; Canvas keeps its names and re-importing keeps the new one.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn rename(&self, Parameters(p): Parameters<RenameParams>) -> ToolResult<RenameParams> {
        let done = match p.assignment_id {
            Some(assignment_id) => self.service.rename_assignment(
                AssignmentKey {
                    course_id: p.course_id,
                    assignment_id,
                },
                &p.name,
            ),
            None => self.service.rename_course(p.course_id, &p.name),
        };
        ok(done.map(|()| p))
    }

    #[tool(
        description = "Take an assignment, or (omit assignment_id) a course with all its assignments, out of TATA. Only when the TA asks. Canvas is not touched; files move to the workspace's .tata/removed, grades and edits are kept, and importing again brings them back.",
        annotations(destructive_hint = true)
    )]
    async fn remove(&self, Parameters(p): Parameters<RemoveParams>) -> ToolResult<Removed> {
        let course_id = p.course_id;
        let done = p.assignment_id.map_or_else(
            || self.service.remove_course(course_id),
            |assignment_id| {
                self.service.remove_assignment(AssignmentKey {
                    course_id,
                    assignment_id,
                })
            },
        );
        ok(done.map(|dir| Removed {
            moved_to: dir.display().to_string(),
        }))
    }

    #[tool(
        description = "Every student of an assignment: submission state (late/missing), convert and grade state with errors, score, hand edits with their source, and whether the TA reviewed it. grades_hidden: whether new grades stay hidden until posted, i.e. the Canvas grade posting policy is Manual (null when Canvas could not be read).",
        annotations(read_only_hint = true)
    )]
    async fn assignment_status(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<AssignmentStatus> {
        let mut status = match self.service.assignment_status(t.key()) {
            Ok(status) => status,
            Err(e) => return ok(Err(e)),
        };
        status.grades_hidden = self.service.grades_hidden(t.key()).await.ok();
        ok(Ok(status))
    }

    #[tool(
        description = "Each assignment of a course and how far it has come: students, submitted, graded, failed, reviewed by the TA, sent to Canvas, and the mean score. Local; does not read Canvas.",
        annotations(read_only_hint = true)
    )]
    async fn course_progress(
        &self,
        Parameters(p): Parameters<CourseParams>,
    ) -> ToolResult<CourseProgress> {
        ok(self.service.course_progress(p.course_id))
    }

    #[tool(
        description = "A student's submission as the Markdown the model grades, plus original file and image names.",
        annotations(read_only_hint = true)
    )]
    async fn get_submission(
        &self,
        Parameters(s): Parameters<StudentTarget>,
    ) -> ToolResult<SubmissionView> {
        let key = AssignmentKey {
            course_id: s.course_id,
            assignment_id: s.assignment_id,
        };
        ok(self.service.submission(key, s.student_id))
    }

    #[tool(
        description = "A student's grade per criterion: allowed levels, effective and model rating, feedback, the model's reasoning, points, and any hand edit.",
        annotations(read_only_hint = true)
    )]
    async fn get_grade(&self, Parameters(s): Parameters<StudentTarget>) -> ToolResult<GradeView> {
        let key = AssignmentKey {
            course_id: s.course_id,
            assignment_id: s.assignment_id,
        };
        ok(self.service.grade(key, s.student_id))
    }

    #[tool(
        description = "Correct one criterion of a student's grade: set rating and/or feedback, or clear=true to restore the model's verdict. Returns the updated grade. Recorded as an MCP edit.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_override(
        &self,
        Parameters(p): Parameters<OverrideParams>,
    ) -> ToolResult<GradeView> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.set_override(key, p.student_id, &p.request))
    }

    #[tool(
        description = "Mark a student's grade as reviewed by the TA, or not. Only when the TA says they looked at it. Grading again, or set_override, undoes it. Returns the grade.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_reviewed(&self, Parameters(p): Parameters<ReviewParams>) -> ToolResult<GradeView> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.set_reviewed(key, p.student_id, p.reviewed))
    }

    #[tool(
        description = "Start pipeline stages (fetch, convert, grade, score) for an assignment in the background. Returns a job; poll job_status until state is not 'running'.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn run_stages(&self, Parameters(p): Parameters<RunParams>) -> ToolResult<JobStatus> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.start_run(
            key,
            p.stages,
            RunOptions {
                force: p.force,
                student: p.student_id,
                students: p.student_ids,
                unscored: p.unscored,
            },
        ))
    }

    #[tool(
        description = "Progress of a job started by run_stages: current stage, counts, per-student failures, notices.",
        annotations(read_only_hint = true)
    )]
    async fn job_status(&self, Parameters(p): Parameters<JobParams>) -> ToolResult<JobStatus> {
        ok(self.service.job_status(p.job_id))
    }

    #[tool(
        description = "All jobs started in this session.",
        annotations(read_only_hint = true)
    )]
    async fn list_jobs(&self) -> ToolResult<Jobs> {
        Ok(Json(Jobs {
            jobs: self.service.jobs(),
        }))
    }

    #[tool(
        description = "Stop a job after the students in progress; finished work is kept.",
        annotations(destructive_hint = false)
    )]
    async fn cancel_job(&self, Parameters(p): Parameters<JobParams>) -> ToolResult<JobStatus> {
        ok(self.service.cancel_job(p.job_id))
    }

    #[tool(
        description = "Class statistics for an assignment (mean, median, spread, grade bands) and, per criterion, average credit, full/zero-credit rates, and how often each rating was given. TA edits included.",
        annotations(read_only_hint = true)
    )]
    async fn analyze_assignment(
        &self,
        Parameters(p): Parameters<AnalyzeParams>,
    ) -> ToolResult<Analysis> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        if p.write {
            ok(self.service.write_analysis(key))
        } else {
            ok(self.service.analysis(key))
        }
    }

    #[tool(
        description = "Write every graded student's effective grade (overrides applied, model verdicts and reasoning kept) as export/<student id>.json, all of them as export/grades.csv (a row per student), for a quiz graded per question export/quiz-questions.csv (a row per student and question with its comment, to enter in Canvas's grader), plus export/manifest.json, and return the manifest.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn export_grades(&self, Parameters(t): Parameters<Target>) -> ToolResult<ExportManifest> {
        ok(self.service.export_grades(t.key()))
    }

    #[tool(
        description = "Providers a model can be added from (local servers first), with their address and the environment variable their key usually lives in.",
        annotations(read_only_hint = true)
    )]
    async fn list_model_presets(
        &self,
        Parameters(p): Parameters<PresetSearch>,
    ) -> ToolResult<Presets> {
        let needle = p.search.unwrap_or_default().to_lowercase();
        let presets = self
            .service
            .model_presets()
            .into_iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&needle) || p.id.to_lowercase().contains(&needle)
            })
            .collect();
        Ok(Json(Presets { presets }))
    }

    #[tool(
        description = "Models the bundled catalog knows for a preset: vision support, context size, and the output mode TATA uses.",
        annotations(read_only_hint = true)
    )]
    async fn list_catalog_models(
        &self,
        Parameters(p): Parameters<PresetId>,
    ) -> ToolResult<CatalogModels> {
        Ok(Json(CatalogModels {
            models: self.service.catalog_models(&p.preset),
        }))
    }

    #[tool(
        description = "Models a saved model's server offers right now (asks the server).",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn list_available_models(
        &self,
        Parameters(p): Parameters<ModelName>,
    ) -> ToolResult<ServerModels> {
        let provider = self
            .service
            .pipeline()
            .workspace
            .provider(&p.name)
            .map_err(|e| e.to_string())?;
        let key = self.service.pipeline().secrets.provider_key(&provider);
        ok(self
            .service
            .available_models(&provider.base_url, key)
            .await
            .map(|models| ServerModels { models }))
    }

    #[tool(
        description = "Send a saved model a one-word request to check its address, key, and model id.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn test_model(
        &self,
        Parameters(p): Parameters<ModelName>,
    ) -> ToolResult<tata_service::TestReport> {
        let provider = self
            .service
            .pipeline()
            .workspace
            .provider(&p.name)
            .map_err(|e| e.to_string())?;
        ok(self.service.test_model(&provider, None).await)
    }

    #[tool(
        description = "Add a model to the library (or replace one of that name) from a preset or an address. API keys are never accepted here: name an environment variable (key_env), or the user saves the key with `tata secret set <name>` or in the app.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn save_model(&self, Parameters(p): Parameters<NewModel>) -> ToolResult<ModelView> {
        ok(self.service.add_model(&p))
    }

    #[tool(
        description = "The rubric attached to an assignment on Canvas (read now): criteria and points, which criteria have no notes for the model, the library rubric linked to it, and the suggestion: import (grade with it), link (the assignment's rubric already matches), or none.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn get_canvas_rubric(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<CanvasRubricAnswer> {
        ok(self
            .service
            .refresh_canvas_rubric(t.key())
            .await
            .map(|rubric| CanvasRubricAnswer { rubric }))
    }

    #[tool(
        description = "Grade an assignment with its Canvas rubric: save it to the library with Canvas's criteria, rating labels, and points; have the assignment's model write notes for criteria Canvas left without descriptions (unless no_fill); make it the assignment's rubric and link the two so publishing posts to those exact criteria and ratings. Nothing is written to Canvas.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn import_canvas_rubric(
        &self,
        Parameters(p): Parameters<ImportRubricParams>,
    ) -> ToolResult<RubricImport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.import_canvas_rubric(key, &p.options).await)
    }

    #[tool(
        description = "Link the assignment's rubric to its Canvas rubric when they already match (same criteria names and points). Nothing is written to Canvas.",
        annotations(
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn link_canvas_rubric(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<CanvasRubricInfo> {
        ok(self.service.link_canvas_rubric(t.key()).await)
    }

    #[tool(
        description = "Compare the assignment's linked rubric with Canvas (read now) and with the last sync: state (in_sync, canvas_changed, local_changed, both_changed, not_linked), the changes on each side (structural ones change scores), and other assignments using the same library rubric.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn rubric_sync_status(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<RubricSync> {
        ok(self.service.rubric_sync(t.key()).await)
    }

    #[tool(
        description = "Update the linked library rubric from Canvas: criteria, labels, and points follow Canvas; notes written in TATA are kept; the model writes notes for criteria new on Canvas unless no_fill. Changes the rubric for every assignment using it, and grades are redone on the next run.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn pull_canvas_rubric(
        &self,
        Parameters(p): Parameters<PullParams>,
    ) -> ToolResult<RubricImport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.pull_canvas_rubric(key, p.no_fill).await)
    }

    #[tool(
        description = "Send the library rubric's changes to its linked Canvas rubric. Wording is changed in place; changes to points, levels, or criteria create a new Canvas rubric for this assignment (grades already on Canvas stay with the old one; publish again). Criterion descriptions and level guidance are sent only when the publish.sync_descriptions setting is on. Check rubric_sync_status first. Without confirm this returns the changes and sends nothing.",
        annotations(
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn push_rubric_to_canvas(
        &self,
        Parameters(p): Parameters<PushParams>,
    ) -> ToolResult<RubricPush> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.push_rubric(key, p.confirm).await)
    }

    #[tool(
        description = "Have the assignment's model write notes (what earns credit, when to pick each level) for criteria of its rubric that have none. Existing text is kept.",
        annotations(
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn fill_rubric_notes(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<RubricImport> {
        ok(self.service.fill_rubric_notes(t.key()).await)
    }

    #[tool(
        description = "A library prompt's Markdown text.",
        annotations(read_only_hint = true)
    )]
    async fn get_prompt(&self, Parameters(p): Parameters<PromptName>) -> ToolResult<PromptView> {
        ok(self.service.prompt(&p.name))
    }

    #[tool(
        description = "Save a library prompt (new, or replacing one of that name). Assignments using it regrade the affected students on their next run.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn save_prompt(&self, Parameters(p): Parameters<PromptSave>) -> ToolResult<PromptView> {
        ok(self.service.save_prompt(&p.name, &p.text))
    }

    #[tool(
        description = "Rename a library rubric, prompt, or model; every setting that uses it follows. Returns the workspace overview.",
        annotations(destructive_hint = false, idempotent_hint = false)
    )]
    async fn rename_library_item(
        &self,
        Parameters(p): Parameters<LibraryRename>,
    ) -> ToolResult<WorkspaceStatus> {
        ok(self
            .service
            .rename_library_item(p.kind.library(), &p.from, &p.to)
            .and_then(|()| self.service.workspace_status()))
    }

    #[tool(
        description = "Delete a library rubric, prompt, or model; refused while an assignment still uses it. Returns the workspace overview.",
        annotations(destructive_hint = true, idempotent_hint = false)
    )]
    async fn delete_library_item(
        &self,
        Parameters(p): Parameters<LibraryItem>,
    ) -> ToolResult<WorkspaceStatus> {
        ok(self
            .service
            .delete_library_item(p.kind.library(), &p.name)
            .and_then(|()| self.service.workspace_status()))
    }

    #[tool(
        description = "All settings in effect at the workspace, a course, or an assignment (levels above applied), which keys that level sets itself, and any out-of-range values.",
        annotations(read_only_hint = true)
    )]
    async fn get_settings(
        &self,
        Parameters(p): Parameters<LevelParams>,
    ) -> ToolResult<SettingsView> {
        ok(self.service.settings_at(p.level))
    }

    #[tool(
        description = "Set one setting (section.key) at the workspace, a course, or an assignment; value null resets it to the level above. Invalid values are refused and nothing changes.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_setting(
        &self,
        Parameters(p): Parameters<SetSettingParams>,
    ) -> ToolResult<SettingsView> {
        ok(self
            .service
            .set_setting(p.level, &p.field, p.value.as_ref()))
    }

    #[tool(
        description = "Every student's Canvas status (none, late, missing, extended, excused), seconds late, Canvas's late deduction, the score TATA would publish, and whether a submission on Canvas was never fetched (not_fetched). Reads Canvas.",
        annotations(read_only_hint = true, open_world_hint = true)
    )]
    async fn list_submissions(&self, Parameters(t): Parameters<Target>) -> ToolResult<Submissions> {
        ok(self
            .service
            .submissions(t.key())
            .await
            .map(|submissions| Submissions { submissions }))
    }

    #[tool(
        description = "Set students' late/missing/extended/excused status on Canvas. With confirm=false (default) nothing is sent: each student's current row is returned to review. With confirm=true each change is sent, re-read from Canvas, verified, and logged; a failed write stops the rest.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn set_submission_statuses(
        &self,
        Parameters(p): Parameters<StatusParams>,
    ) -> ToolResult<StatusBatch> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self
            .service
            .set_submission_statuses(key, &p.changes, p.confirm)
            .await)
    }

    #[tool(
        description = "The log of status changes made from TATA: when, which front end, the student, the field, and old and new values.",
        annotations(read_only_hint = true)
    )]
    async fn submission_status_log(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<StatusLog> {
        ok(self
            .service
            .submission_changes(t.key())
            .map(|changes| StatusLog { changes }))
    }

    #[tool(
        description = "Publish an assignment's grades to Canvas (rubric, scores, per-criterion comments; non-submitters past their due date marked missing). With confirm=false (default) nothing is sent: review the returned plan (blockers stop a send; hand_graded students and placeholders (a Canvas score on an ungraded submission) are kept unless overwrite; ungraded_submitters submitted on Canvas but have no local grade, so fetch and grade them first), then call again with the same options plus confirm=true and its plan_id. A confirmed call verifies by re-reading Canvas. When rubric_mismatch is set, choose replace_rubric or no_rubric. grades_hidden says whether the assignment's grade posting policy is Manual: a send into an automatic one, or a change to a grade the student can already see, is refused (the instructor sets the policy or hides grades in Canvas; allow_unmuted only on their explicit request), and a send fails if Canvas released any posted grade to students (posted_at set). Posted grades stay hidden until the instructor releases them in Canvas after review.",
        annotations(
            destructive_hint = true,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn publish_grades(
        &self,
        Parameters(p): Parameters<PublishParams>,
    ) -> ToolResult<PublishReport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self
            .service
            .publish_grades(
                key,
                PublishOptions {
                    confirm: p.confirm,
                    verify_only: p.verify_only,
                    ungraded_only: p.ungraded_only,
                    student: p.student_id,
                    no_rubric: p.no_rubric,
                    overwrite: p.overwrite,
                    no_mark_missing: p.no_mark_missing,
                    replace_rubric: p.replace_rubric,
                    allow_unmuted: p.allow_unmuted,
                    quiz_total: p.quiz_total,
                    plan_id: p.plan_id,
                },
            )
            .await)
    }

    #[tool(
        description = "Compare every pair of converted submissions for copied code or prose (instructions and starter code excluded), store the results, and return pairs above the assignment's threshold.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn check_similarity(
        &self,
        Parameters(t): Parameters<Target>,
    ) -> ToolResult<SimilarityReport> {
        ok(self.service.check_similarity(t.key()))
    }

    #[tool(
        description = "Across a course's checked assignments: pairs who overlap unusually again and again (Stouffer-combined z-scores) and students whose best match is repeatedly unusual, flagged by the course's alpha. Run check_similarity on each assignment (or check_course_similarity) first.",
        annotations(read_only_hint = true)
    )]
    async fn course_similarity(
        &self,
        Parameters(p): Parameters<CourseParams>,
    ) -> ToolResult<CourseSimilarity> {
        ok(self.service.course_similarity(p.course_id))
    }

    #[tool(
        description = "Set (path) or remove (no path) the starter template whose contents never count as copying; the file is converted to check it, copied into the assignment, and stored results are rechecked.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn set_similarity_template(
        &self,
        Parameters(p): Parameters<TemplateParams>,
    ) -> ToolResult<SimilarityReport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self
            .service
            .set_similarity_template(key, p.path.as_deref().map(std::path::Path::new)))
    }

    #[tool(
        description = "Check similarity on every assignment of a course, then return the course-wide view (as course_similarity). Assignments that cannot be checked are listed in `unchecked` with the reason.",
        annotations(destructive_hint = false, idempotent_hint = true)
    )]
    async fn check_course_similarity(
        &self,
        Parameters(p): Parameters<CourseParams>,
    ) -> ToolResult<CourseSimilarity> {
        ok(self.service.check_course_similarity(p.course_id))
    }

    #[tool(
        description = "Stored similarity results for an assignment, at or above min_percent.",
        annotations(read_only_hint = true)
    )]
    async fn list_similar_pairs(
        &self,
        Parameters(p): Parameters<SimilarityParams>,
    ) -> ToolResult<SimilarityReport> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.similarity(key, p.min_percent))
    }

    #[tool(
        description = "Two students' submissions with the byte ranges they share, to judge whether an overlap is copying.",
        annotations(read_only_hint = true)
    )]
    async fn compare_pair(
        &self,
        Parameters(p): Parameters<PairParams>,
    ) -> ToolResult<PairComparison> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.compare_pair(key, p.student_a, p.student_b))
    }

    #[tool(
        description = "A library rubric: criteria with ids, points, scales, grading schemes, and the TOML text.",
        annotations(read_only_hint = true)
    )]
    async fn get_rubric(&self, Parameters(p): Parameters<RubricName>) -> ToolResult<RubricView> {
        ok(self.service.rubric(&p.name))
    }

    #[tool(
        description = "Check rubric TOML and list every problem without saving.",
        annotations(read_only_hint = true)
    )]
    async fn validate_rubric(
        &self,
        Parameters(p): Parameters<RubricText>,
    ) -> ToolResult<Validation> {
        let problems = Service::validate_rubric(&p.toml);
        Ok(Json(Validation {
            valid: problems.is_empty(),
            problems,
        }))
    }

    #[tool(
        description = "Draft a rubric from an assignment's instructions with its grading model (ternary criteria with descriptions and points), noting values the assignment leaves to students. For a quiz it is instead one criterion per question (question set, worth the question's points on Canvas), made without a model. Optionally save it under a new library name.",
        annotations(destructive_hint = false)
    )]
    async fn draft_rubric(
        &self,
        Parameters(p): Parameters<DraftParams>,
    ) -> ToolResult<RubricDraft> {
        let key = AssignmentKey {
            course_id: p.course_id,
            assignment_id: p.assignment_id,
        };
        ok(self.service.draft_rubric(key, p.save_as.as_deref()).await)
    }

    #[tool(
        description = "Validate and save a rubric to the library under a name, replacing any rubric with that name.",
        annotations(destructive_hint = true, idempotent_hint = true)
    )]
    async fn save_rubric(
        &self,
        Parameters(p): Parameters<SaveRubricParams>,
    ) -> ToolResult<RubricView> {
        ok(self.service.save_rubric(&p.name, &p.toml))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for TataMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("tata", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Serves until the client disconnects.
pub(crate) async fn serve(service: Service) -> anyhow::Result<()> {
    TataMcp::new(service)
        .serve(stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
