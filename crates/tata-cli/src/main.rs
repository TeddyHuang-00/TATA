//! `tata` — the command-line face of TATA, for people and agents.
//!
//! Every command goes through `tata-service`. With `--json` the command
//! prints the service's response as JSON, so scripts and agents can rely on
//! its shape.
//!
//! Secrets come from the environment (or a `.env` file in the workspace):
//! `CANVAS_ACCESS_TOKEN`, and provider keys via `${VAR}` placeholders or
//! `TATA_<PROVIDER>_API_KEY`.
//!
//! `tata mcp` serves the same operations to MCP clients over stdio, and
//! `tata skill` prints the agent skill that explains how to use both.
//!
//! Exit codes: 0 success, 1 error (including a `publish --yes` that sent
//! nothing because its students were held back), 2 usage error, 3 some
//! students failed.

mod mcp;
mod skill;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result};
use clap::{Parser, Subcommand, ValueEnum};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use serde::Serialize;
use tata_core::{
    edit::TomlFile,
    store::Source,
    workspace::{LibraryKind, Workspace},
};
use tata_pipeline::{Event, ItemStatus, Sink};
use tata_service::{
    AssignmentKey, OverrideRequest, PublishOptions, RunOptions, Service, SettingsLevel,
    SettingsPatch, StageName, StageState, StatusRequest, SubmissionRow, SubmissionStatusChange,
};
use tokio_util::sync::CancellationToken;

// Doc comments here are `--help` text, not rustdoc.
#[allow(clippy::doc_markdown, rustdoc::bare_urls)]
#[derive(Parser)]
#[command(name = "tata", version, about = "TATA-Assisted Teaching Assistant")]
struct Cli {
    /// Workspace folder (default: $TATA_WORKSPACE, the current folder if it
    /// is a workspace, else ~/TATA).
    #[arg(long, short = 'w', global = true, env = "TATA_WORKSPACE")]
    workspace: Option<PathBuf>,
    /// Print machine-readable JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[allow(clippy::doc_markdown, rustdoc::bare_urls)]
#[derive(Subcommand)]
enum Command {
    /// Create a workspace with starter prompts, an example rubric, and a local
    /// Ollama provider.
    Init {
        /// Canvas address, e.g. https://school.instructure.com
        #[arg(long)]
        canvas: Option<String>,
    },
    /// Model providers: presets, available models, and a quick test.
    Model {
        #[command(subcommand)]
        action: ModelAction,
    },
    /// Store the Canvas token or a model's API key in the system keyring
    /// (where the app keeps them too).
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Update TATA to the newest release (only the program; your workspace
    /// is not touched).
    Update {
        /// Only report whether a newer release exists.
        #[arg(long)]
        check: bool,
    },
    /// Move a TATA v1 data folder into this workspace (created if needed),
    /// keeping its grades. The v1 folder is not changed.
    Migrate {
        /// The v1 `data` folder (with rubrics/, prompt/, and course folders).
        v1: PathBuf,
        /// Show what would move without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show the workspace, or one assignment's students and grading state.
    Status {
        /// <course id>/<assignment id>
        target: Option<AssignmentKey>,
    },
    /// Each assignment of a course: submitted, graded, reviewed, and sent.
    Progress { course: u64 },
    /// List your Canvas courses (teaching ones; --all for every course).
    Courses {
        #[arg(long)]
        all: bool,
    },
    /// List a course's Canvas assignments (all, or one module's, or those
    /// whose title contains some text).
    Assignments {
        course: u64,
        #[command(flatten)]
        filter: FilterArgs,
    },
    /// List a course's Canvas discussion topics, and which assignments here
    /// are graded from each.
    Discussions { course: u64 },
    /// Discussions: import an ungraded topic, link one, see participation
    /// or the whole thread.
    Discussion {
        #[command(subcommand)]
        action: DiscussionAction,
    },
    /// Quizzes: import a quiz's answers from its Student Analysis export.
    Quiz {
        #[command(subcommand)]
        action: QuizAction,
    },
    /// Import Canvas assignments: <course id>/<assignment id> pairs, or a
    /// course id with --module and/or --search.
    Import {
        /// <course>/<assignment> pairs, or one course id with a filter.
        #[arg(required = true, value_name = "TARGET")]
        targets: Vec<String>,
        #[command(flatten)]
        filter: FilterArgs,
        /// Import every match when the filter finds more than one.
        #[arg(long)]
        yes: bool,
    },
    /// Show or change an assignment's rubric, model, prompts, and options.
    Setup {
        target: AssignmentKey,
        #[arg(long)]
        rubric: Option<String>,
        #[arg(long)]
        provider: Option<String>,
        /// Prompt names, comma separated, in order.
        #[arg(long, value_delimiter = ',')]
        prompts: Option<Vec<String>>,
        #[arg(long)]
        max_parallel: Option<u32>,
        #[arg(long)]
        visual: Option<bool>,
    },
    /// Library prompts: show or save.
    Prompt {
        #[command(subcommand)]
        action: PromptAction,
    },
    /// Rename or delete a library rubric, prompt, or model.
    Library {
        #[command(subcommand)]
        action: LibraryAction,
    },
    /// Show or change settings for the workspace, a course, or an assignment.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Rename a course (`12345`) or assignment (`12345/67890`) in TATA only.
    Rename {
        /// A course id, or course/assignment ids.
        target: String,
        /// The new name.
        name: String,
    },
    /// Take a course (`12345`) or assignment (`12345/67890`) out of TATA.
    /// Canvas is not touched; grades are kept, and importing brings it back.
    Remove {
        /// A course id, or course/assignment ids.
        target: String,
    },
    /// Run pipeline stages (default: fetch, convert, grade, score).
    Run {
        target: AssignmentKey,
        #[arg(long, short, value_delimiter = ',')]
        stages: Vec<StageArg>,
        /// Grade every student again, even when nothing changed.
        #[arg(long, conflicts_with = "unscored")]
        force: bool,
        /// Grade only these students again, comma separated (implies --force
        /// for them).
        #[arg(long, value_name = "UID", value_delimiter = ',')]
        student: Vec<u64>,
        /// Grade only students with no grade yet (first-time grading), even
        /// when the model or rubric changed for everyone else.
        #[arg(long)]
        unscored: bool,
    },
    /// Print a student's converted submission.
    Submission { target: AssignmentKey, student: u64 },
    /// Each student's Canvas status (late, missing, excused) and grade.
    Submissions { target: AssignmentKey },
    /// Change when submissions are late, missing, extended, or excused.
    Late {
        #[command(subcommand)]
        action: LateAction,
    },
    /// Print the submission status change log.
    Log { target: AssignmentKey },
    /// Show a student's grade, criterion by criterion.
    Grade {
        target: AssignmentKey,
        student: u64,
        /// Grade this student again first, even if nothing changed.
        #[arg(long)]
        force: bool,
    },
    /// Change one criterion of a student's grade (or --clear to restore the
    /// model's).
    Override {
        target: AssignmentKey,
        student: u64,
        /// Criterion id, as shown by `tata grade`.
        criterion: String,
        #[arg(long)]
        rating: Option<String>,
        #[arg(long)]
        feedback: Option<String>,
        #[arg(long, conflicts_with_all = ["rating", "feedback"])]
        clear: bool,
    },
    /// Mark students' grades as reviewed (or --clear), as the app does.
    Review {
        target: AssignmentKey,
        #[arg(required = true, value_name = "UID")]
        students: Vec<u64>,
        /// Mark them not reviewed.
        #[arg(long)]
        clear: bool,
    },
    /// Each student's score for an assignment, by name (or --by-uid).
    Scores {
        target: AssignmentKey,
        /// Order by student id instead of name.
        #[arg(long)]
        by_uid: bool,
    },
    /// Inspect, check, or save library rubrics.
    Rubric {
        #[command(subcommand)]
        action: RubricAction,
    },
    /// Class statistics and how students did on each criterion.
    Analyze { target: AssignmentKey },
    /// Write every graded student's effective grade under export/: JSON files,
    /// and grades.csv for a spreadsheet.
    Export { target: AssignmentKey },
    /// Publish grades to Canvas. Without --yes this is a dry run that sends
    /// nothing.
    Publish {
        target: AssignmentKey,
        /// Actually send the grades (after reviewing the dry run).
        #[arg(long)]
        yes: bool,
        /// Read Canvas and report differences; send nothing.
        #[arg(long, conflicts_with_all = ["yes", "ungraded_only"])]
        verify_only: bool,
        /// Only grade rows Canvas has not graded yet.
        #[arg(long, alias = "missing-only")]
        ungraded_only: bool,
        /// Only publish this student.
        #[arg(long, value_name = "UID")]
        student: Option<u64>,
        /// Post total scores only: never require, check, or create a Canvas
        /// rubric.
        #[arg(long)]
        no_rubric: bool,
        /// Also replace grades someone entered on Canvas by hand, and scores on
        /// submissions Canvas does not count as graded.
        #[arg(long)]
        overwrite: bool,
        /// Do not mark students who never submitted as missing.
        #[arg(long)]
        no_mark_missing: bool,
        /// Post totals to a quiz's assignment, accepting that grading a
        /// question on Canvas later replaces them.
        #[arg(long)]
        quiz_total: bool,
        /// Attach this rubric in place of a mismatched one on Canvas.
        #[arg(long, conflicts_with = "no_rubric")]
        replace_rubric: bool,
        /// Send even though students will see the grades immediately (the
        /// assignment posts grades automatically, or a grade is already
        /// posted). Run `tata grades hold` (or `hide`) first instead.
        #[arg(long, conflicts_with = "verify_only")]
        allow_unmuted: bool,
    },
    /// Who sees an assignment's grades on Canvas: hold new grades until
    /// released, hide grades already shown, or release them to students.
    Grades {
        access: AccessArg,
        target: AssignmentKey,
    },
    /// Pairs of students whose submissions overlap (--check to recompute).
    Similarity {
        target: AssignmentKey,
        /// Recompute from the converted submissions first.
        #[arg(long)]
        check: bool,
        /// Lowest similarity to list, in percent (default: the assignment's
        /// threshold).
        #[arg(long)]
        min: Option<f64>,
        /// Starter file handed to students (any format TATA converts); its
        /// contents never count as copying.
        #[arg(long, value_name = "FILE", conflicts_with = "no_template")]
        template: Option<std::path::PathBuf>,
        /// Remove the starter template.
        #[arg(long)]
        no_template: bool,
    },
    /// Pairs and students who overlap unusually across a course's checked
    /// assignments.
    Integrity {
        course: u64,
        /// Check similarity on every assignment of the course first.
        #[arg(long)]
        check: bool,
    },
    /// Show what two students' submissions share.
    Compare {
        target: AssignmentKey,
        student_a: u64,
        student_b: u64,
    },
    /// Serve TATA's operations to an MCP client (e.g. Claude Code) over stdio.
    Mcp,
    /// Print the agent skill: how an AI agent should use this CLI and the MCP
    /// server, and what the TA expects of it. Or install it as a skill.
    Skill {
        /// Write it into this skills folder as `tata/` (e.g. ~/.claude/skills)
        /// instead of printing it.
        #[arg(long, value_name = "DIR")]
        install: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ModelAction {
    /// Providers you can add a model from (local servers first).
    Presets {
        /// Only presets whose name or id contains this.
        search: Option<String>,
    },
    /// Models a saved model's server offers right now.
    Available { name: String },
    /// Send a saved model a one-word request.
    Test { name: String },
    /// Download the current model catalog (presets work offline without it).
    Refresh,
    /// Add a model to the library (or replace one of that name, keeping its
    /// key and temperature while it stays on the same server).
    Add {
        /// Library name for it, e.g. `deepseek`.
        name: String,
        /// The model id the server knows it by.
        #[arg(long)]
        model: String,
        /// A preset id from `tata model presets` (fills in the address).
        #[arg(long, required_unless_present = "base_url")]
        preset: Option<String>,
        /// The server's address, without a preset.
        #[arg(long)]
        base_url: Option<String>,
        /// `tool_call`, `json_schema`, or `json` (default: what the catalog
        /// knows).
        #[arg(long)]
        mode: Option<String>,
        /// Read the key from this environment variable instead of the keyring.
        #[arg(long)]
        key_env: Option<String>,
    },
    /// Grade with this model unless a course or assignment picks another.
    Default { name: String },
}

#[derive(Subcommand)]
enum SecretAction {
    /// Save a secret; you are prompted for it (it is not echoed), or pipe it
    /// in on standard input.
    Set {
        /// `canvas`, or the name of a model in the library.
        name: String,
    },
    /// Remove a secret from the keyring.
    Clear {
        /// `canvas`, or the name of a model in the library.
        name: String,
    },
    /// Show whether each secret is set (never the values).
    Status,
}

#[derive(Subcommand)]
enum RubricAction {
    /// Print a rubric.
    Show { name: String },
    /// Check a rubric file and list every problem.
    Validate { file: PathBuf },
    /// Validate a rubric file and save it to the library under NAME.
    Save { name: String, file: PathBuf },
    /// The rubric attached to an assignment on Canvas, and what to do with it.
    Canvas { target: AssignmentKey },
    /// Grade an assignment with its Canvas rubric: save it to the library,
    /// have the model write the notes Canvas leaves out, and link the two.
    Import {
        target: AssignmentKey,
        /// Library name (default: the Canvas title).
        #[arg(long)]
        save_as: Option<String>,
        /// Leave criteria without notes for you to write.
        #[arg(long)]
        no_fill: bool,
    },
    /// Link the assignment's rubric to the Canvas one when they already match.
    Link { target: AssignmentKey },
    /// Compare the linked rubric with Canvas: what changed on each side.
    Sync { target: AssignmentKey },
    /// Update the library rubric from Canvas (notes written here are kept).
    Pull {
        target: AssignmentKey,
        /// Leave criteria new on Canvas without notes.
        #[arg(long)]
        no_fill: bool,
    },
    /// Send the library rubric's changes to Canvas (descriptions only with
    /// `publish.sync_descriptions`). Without --yes this shows them and sends
    /// nothing.
    Push {
        target: AssignmentKey,
        /// Send the changes to Canvas.
        #[arg(long)]
        yes: bool,
    },
    /// Have the assignment's model write notes for criteria that have none.
    Fill { target: AssignmentKey },
    /// Draft a rubric from an assignment's instructions with its model (a
    /// quiz's: one criterion per question, without a model).
    Draft {
        target: AssignmentKey,
        /// Save the draft to the library under this new name.
        #[arg(long)]
        save_as: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum AccessArg {
    /// Grades entered from now on wait until released (posting policy Manual).
    Hold,
    /// Hide the grades students can already see.
    Hide,
    /// Show every graded student their grade.
    Release,
}

#[derive(Clone, Copy, ValueEnum)]
enum StageArg {
    Fetch,
    Convert,
    Grade,
    Score,
}

#[derive(Subcommand)]
enum PromptAction {
    /// Print a prompt.
    Show { name: String },
    /// Save a Markdown file to the library under NAME (replacing it if it
    /// exists).
    Save { name: String, file: PathBuf },
}

#[derive(Clone, Copy, ValueEnum)]
enum KindArg {
    Rubric,
    Prompt,
    Model,
}

impl KindArg {
    const fn kind(self) -> LibraryKind {
        match self {
            Self::Rubric => LibraryKind::Rubric,
            Self::Prompt => LibraryKind::Prompt,
            Self::Model => LibraryKind::Provider,
        }
    }
}

#[derive(Subcommand)]
enum LibraryAction {
    /// List the library.
    List,
    /// Rename an item; every setting that uses it follows.
    Rename {
        kind: KindArg,
        from: String,
        to: String,
    },
    /// Delete an item (refused while an assignment uses it).
    Delete { kind: KindArg, name: String },
}

/// Narrows a course's Canvas assignments.
#[derive(clap::Args, Clone, Default)]
struct FilterArgs {
    /// Only assignments in this module (its id, or part of its name).
    #[arg(long)]
    module: Option<String>,
    /// Only assignments whose title contains this (any case).
    #[arg(long)]
    search: Option<String>,
}

impl FilterArgs {
    const fn is_set(&self) -> bool {
        self.module.is_some() || self.search.is_some()
    }

    fn into_filter(self) -> tata_service::AssignmentFilter {
        tata_service::AssignmentFilter {
            module: self.module,
            search: self.search,
        }
    }
}

/// What `tata import` was asked for.
#[derive(Debug, PartialEq)]
enum ImportRequest {
    /// Explicit assignments.
    Keys(Vec<AssignmentKey>),
    /// The assignments of a course a filter finds.
    Find(u64),
}

fn import_request(targets: &[String], filter: &FilterArgs) -> Result<ImportRequest> {
    if let [only] = targets
        && !only.contains('/')
    {
        let course = only
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("expected a course id, got '{only}'"))?;
        anyhow::ensure!(
            filter.is_set(),
            "to import from course {course}, add --module or --search (or give \
             <course>/<assignment> pairs)"
        );
        return Ok(ImportRequest::Find(course));
    }
    anyhow::ensure!(
        !filter.is_set(),
        "--module and --search take one course id, not <course>/<assignment> pairs"
    );
    targets
        .iter()
        .map(|t| t.parse().map_err(|e: String| anyhow::anyhow!(e)))
        .collect::<Result<_>>()
        .map(ImportRequest::Keys)
}

/// The assignments to import from what a filter found: refuses none, and
/// more than one without `--yes`.
fn import_matches(
    course: u64,
    found: &[tata_service::CanvasAssignment],
    yes: bool,
) -> Result<Vec<AssignmentKey>> {
    match found {
        [] => anyhow::bail!("no assignment in course {course} matches"),
        [_] => {}
        many if !yes => anyhow::bail!(
            "{} assignments match; add --yes to import them all, or narrow the filter",
            many.len()
        ),
        _ => {}
    }
    Ok(found
        .iter()
        .map(|a| AssignmentKey {
            course_id: course,
            assignment_id: a.id,
        })
        .collect())
}

/// Which settings file: the workspace's unless a course or assignment is
/// given (as a leading `12345` or `12345/67890`, or with these flags).
#[derive(clap::Args, Clone, Copy)]
struct LevelArgs {
    /// A course's settings.
    #[arg(long, conflicts_with = "assignment")]
    course: Option<u64>,
    /// An assignment's settings (`<course>/<assignment>`).
    #[arg(long)]
    assignment: Option<AssignmentKey>,
}

/// A leading `12345` or `12345/67890` names a settings level; a setting is
/// always `section.key`, so the two never look alike.
fn as_level(arg: &str) -> Option<SettingsLevel> {
    let arg = arg.trim();
    if let Ok(key) = arg.parse::<AssignmentKey>() {
        return Some(SettingsLevel::Assignment {
            course_id: key.course_id,
            assignment_id: key.assignment_id,
        });
    }
    arg.parse()
        .ok()
        .map(|course_id| SettingsLevel::Course { course_id })
}

impl LevelArgs {
    /// The level from a positional target or the flags (not both).
    fn level(self, target: Option<&str>) -> Result<SettingsLevel> {
        let flagged = match (self.course, self.assignment) {
            (_, Some(key)) => Some(SettingsLevel::Assignment {
                course_id: key.course_id,
                assignment_id: key.assignment_id,
            }),
            (Some(course_id), None) => Some(SettingsLevel::Course { course_id }),
            (None, None) => None,
        };
        let positional = target
            .map(|t| {
                as_level(t).ok_or_else(|| {
                    anyhow::anyhow!(
                        "expected a course id or <course id>/<assignment id>, got '{t}'"
                    )
                })
            })
            .transpose()?;
        match (positional, flagged) {
            (Some(_), Some(_)) => {
                anyhow::bail!("give the course or assignment once: as the first argument or a flag")
            }
            (Some(level), None) | (None, Some(level)) => Ok(level),
            (None, None) => Ok(SettingsLevel::Workspace),
        }
    }
}

/// Splits `[TARGET] FIELD [VALUE]` into the target, if the first argument
/// is one, and the rest.
fn split_target(args: &[String]) -> (Option<&str>, &[String]) {
    match args.split_first() {
        Some((first, rest)) if as_level(first).is_some() => (Some(first.as_str()), rest),
        _ => (None, args),
    }
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Every setting in effect, marking those set at this level.
    Show {
        /// A course id or <course id>/<assignment id> (default: the
        /// workspace).
        target: Option<String>,
        #[command(flatten)]
        at: LevelArgs,
    },
    /// Set `section.key` (e.g. `plagiarism.display_threshold 0.7`,
    /// `publish.labels coding`, `grading.prompts '["system","lab"]'`),
    /// optionally after a course or assignment:
    /// `tata config set 12345/67890 grading.provider basalt`.
    #[command(override_usage = "tata config set [OPTIONS] [TARGET] <FIELD> <VALUE>")]
    Set {
        /// [TARGET] FIELD VALUE: TARGET is a course id or <course
        /// id>/<assignment id> (default: the workspace); VALUE is a number,
        /// true/false, a JSON list, or text.
        #[arg(num_args = 2..=3, required = true, value_name = "ARGS")]
        args: Vec<String>,
        #[command(flatten)]
        at: LevelArgs,
    },
    /// Remove `section.key` from this level so the level above applies,
    /// optionally after a course or assignment:
    /// `tata config reset 12345/67890 grading.provider`.
    #[command(override_usage = "tata config reset [OPTIONS] [TARGET] <FIELD>")]
    Reset {
        /// [TARGET] FIELD: TARGET is a course id or <course id>/<assignment
        /// id> (default: the workspace).
        #[arg(num_args = 1..=2, required = true, value_name = "ARGS")]
        args: Vec<String>,
        #[command(flatten)]
        at: LevelArgs,
    },
}

#[derive(Subcommand)]
enum QuizAction {
    /// Save a quiz's questions and answers from its Student Analysis report
    /// (Canvas: the quiz's Reports, New Quizzes or classic). Students missing
    /// from the report lose their saved answers.
    Import {
        target: AssignmentKey,
        /// The exported CSV.
        file: PathBuf,
    },
    /// Send each student's per-question scores and comments to a classic
    /// quiz (Canvas totals them). A dry run unless --yes with its plan id.
    Publish {
        target: AssignmentKey,
        /// Send the dry run's plan, named by its id.
        #[arg(long, requires = "plan")]
        yes: bool,
        /// The plan id the dry run printed.
        #[arg(long)]
        plan: Option<String>,
        /// Only this student.
        #[arg(long)]
        student: Option<u64>,
    },
    /// One question across the class: each student's answer and their grade
    /// on it.
    Question {
        target: AssignmentKey,
        /// The question, as `Q1`.
        label: String,
    },
    /// The reference answers (quiz/key.toml): written with every question
    /// and version left blank when missing, then checked for gaps.
    Key { target: AssignmentKey },
    /// Write one question's reference answer ("" removes it). Answers it
    /// changes are graded again on the next run.
    Answer {
        target: AssignmentKey,
        /// The question, as `Q1`.
        label: String,
        /// What a full answer covers.
        text: String,
        /// Only for this version (bank item id); otherwise every version.
        #[arg(long)]
        version: Option<String>,
    },
}

#[derive(Subcommand)]
enum DiscussionAction {
    /// Import a discussion topic that no assignment grades, under the topic's
    /// id, to see participation and draft feedback. Nothing is published
    /// for it. A graded topic is imported through its assignment.
    Import {
        course: u64,
        /// The topic id (see `tata discussions <course>`).
        topic: u64,
    },
    /// Grade the assignment from this topic's posts (for an assignment that
    /// collects nothing itself). The next fetch reads the topic.
    Link {
        target: AssignmentKey,
        /// The discussion topic id (see `tata discussions <course>`).
        topic: u64,
    },
    /// Grade the assignment from what students hand in on it again.
    Unlink { target: AssignmentKey },
    /// How each student took part: posts, replies, words, late entries,
    /// replies received, and whether they meet `discussion.*` requirements.
    Participation { target: AssignmentKey },
    /// The whole discussion as Markdown, each reply under what it answers.
    Thread {
        target: AssignmentKey,
        /// Mark this student's entries.
        #[arg(long)]
        student: Option<u64>,
    },
}

#[derive(Subcommand)]
enum LateAction {
    /// Set one student's status; without --yes it only shows the change.
    Set {
        target: AssignmentKey,
        uid: u64,
        /// none, late, missing, extended, or excused
        status: StatusArg,
        /// Days late (only with `late`).
        #[arg(long)]
        days: Option<f64>,
        /// Send the change to Canvas.
        #[arg(long)]
        yes: bool,
    },
    /// Set statuses from a CSV of `uid,status[,days]` (header optional).
    Apply {
        target: AssignmentKey,
        csv: PathBuf,
        /// Send the changes to Canvas.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
enum StatusArg {
    None,
    Late,
    Missing,
    Extended,
    Excused,
}

impl StatusArg {
    const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Late => "late",
            Self::Missing => "missing",
            Self::Extended => "extended",
            Self::Excused => "excused",
        }
    }
}

impl From<StageArg> for StageName {
    fn from(s: StageArg) -> Self {
        match s {
            StageArg::Fetch => Self::Fetch,
            StageArg::Convert => Self::Convert,
            StageArg::Grade => Self::Grade,
            StageArg::Score => Self::Score,
        }
    }
}

fn workspace_root(cli: Option<PathBuf>) -> PathBuf {
    if let Some(path) = cli {
        return path;
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    if cwd.join("tata.toml").is_file() {
        return cwd;
    }
    directories::UserDirs::new().map_or(cwd, |d| d.home_dir().join("TATA"))
}

/// Opens the workspace for `source`.
fn open(root: &std::path::Path, source: Source) -> Result<Service> {
    let _ = dotenvy::from_path(root.join(".env"));
    if !root.join("tata.toml").is_file() {
        anyhow::bail!(
            "run `tata init` first (or pass --workspace); looked in {}",
            root.display()
        );
    }
    // The keyring first (where the app saves them), then the environment and
    // .env.
    Ok(Service::open(
        root,
        Arc::new(tata_secrets::KeyringSecrets),
        source,
    )?)
}

async fn model(root: &std::path::Path, action: ModelAction, json: bool) -> Result<ExitCode> {
    let service = open(root, Source::Cli)?;
    match action {
        ModelAction::Presets { search } => {
            let needle = search.unwrap_or_default().to_lowercase();
            let presets: Vec<_> = service
                .model_presets()
                .into_iter()
                .filter(|p| {
                    p.name.to_lowercase().contains(&needle) || p.id.to_lowercase().contains(&needle)
                })
                .collect();
            emit(json, &presets, |presets| {
                for p in presets {
                    println!("{:24} {:32} {}", p.id, p.name, p.base_url);
                }
            })?;
        }
        ModelAction::Available { name } => {
            let provider = service.pipeline().workspace.provider(&name)?;
            let key = service.pipeline().secrets.provider_key(&provider);
            let models = service.available_models(&provider.base_url, key).await?;
            emit(json, &models, |models| {
                for m in models {
                    println!("{m}");
                }
            })?;
        }
        ModelAction::Test { name } => {
            let provider = service.pipeline().workspace.provider(&name)?;
            let report = service.test_model(&provider, None).await?;
            emit(json, &report, |r| {
                println!("{} answered in {} ms.", r.model, r.millis);
            })?;
        }
        ModelAction::Add {
            name,
            model,
            preset,
            base_url,
            mode,
            key_env,
        } => {
            let before = service.pipeline().workspace.provider(&name).ok();
            let new_key = key_env.is_some();
            let added = service.add_model(&tata_service::NewModel {
                name,
                preset,
                base_url,
                model,
                mode,
                key_env,
                temperature: None,
            })?;
            if !new_key && let Some(old) = before {
                warn_moved_key(&service, &old, &added);
            }
            emit(json, &added, |m| {
                println!(
                    "Saved {} ({} at {}, {}).",
                    m.name, m.model, m.base_url, m.mode
                );
                if let Some(agent) = tata_core::provider::Agent::from_url(&m.base_url) {
                    println!(
                        "It runs {} signed in to your plan (run `{}` once to sign in). \
                         Then: tata model test {}",
                        agent.label(),
                        agent.program(),
                        m.name
                    );
                } else if m.key.is_none() {
                    println!(
                        "If it needs a key: tata secret set {}. Then: tata model test {}",
                        m.name, m.name
                    );
                }
            })?;
        }
        ModelAction::Default { name } => {
            let view = service.set_setting(
                SettingsLevel::Workspace,
                "grading.provider",
                Some(&serde_json::json!(name)),
            )?;
            emit(json, &view, |_| {
                println!("{name} is the default model now.");
            })?;
        }
        ModelAction::Refresh => {
            let count = service.refresh_catalog().await?;
            emit(json, &serde_json::json!({ "presets": count }), |_| {
                println!("Catalog updated: {count} presets.");
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Says on stderr what happened to a model's key when re-adding it moved
/// it to another server.
fn warn_moved_key(
    service: &Service,
    old: &tata_core::provider::Provider,
    added: &tata_service::ModelView,
) {
    if tata_service::same_server(&old.base_url, &added.base_url) {
        return;
    }
    if old.api_key.is_some() {
        eprintln!(
            "warning: {} moved from {} to another server, so its key setting was not kept; \
             pass --key-env or run `tata secret set {}`",
            added.name, old.base_url, added.name
        );
    } else if service.pipeline().secrets.provider_key(old).is_some() {
        eprintln!(
            "warning: the key saved for {} will now be sent to {}; run `tata secret clear {}` \
             if it belongs to {}",
            added.name, added.base_url, added.name, old.base_url
        );
    }
}

fn secret(root: &std::path::Path, action: SecretAction, json: bool) -> Result<ExitCode> {
    use std::io::{IsTerminal, Read};

    use tata_pipeline::{SecretSource, Secrets};
    use tata_secrets::KeyringSecrets;
    // Like every other command, see the workspace's .env too.
    let _ = dotenvy::from_path(root.join(".env"));
    let ws = Workspace::open(root)?;
    let provider = |name: &str| ws.provider(name).map_err(anyhow::Error::from);
    match action {
        SecretAction::Set { name } => {
            let value = if std::io::stdin().is_terminal() {
                rpassword::prompt_password(format!("{name}: "))?
            } else {
                let mut value = String::new();
                std::io::stdin().read_to_string(&mut value)?;
                value
            };
            let value = value.trim();
            anyhow::ensure!(!value.is_empty(), "nothing to save");
            if name == "canvas" {
                KeyringSecrets::set_canvas_token(value)?;
            } else {
                KeyringSecrets::set_provider_key(&provider(&name)?, value)?;
            }
            eprintln!("Saved {name} in the system keyring.");
        }
        SecretAction::Clear { name } => {
            if name == "canvas" {
                KeyringSecrets::set_canvas_token("")?;
            } else {
                KeyringSecrets::set_provider_key(&provider(&name)?, "")?;
            }
            eprintln!("Removed {name} from the system keyring.");
        }
        SecretAction::Status => {
            let mut status = vec![("canvas".to_owned(), KeyringSecrets.canvas_token_source())];
            for name in ws.library_names(tata_core::workspace::LibraryKind::Provider)? {
                let source = provider(&name)
                    .ok()
                    .and_then(|p| KeyringSecrets.provider_key_source(&p));
                status.push((name, source));
            }
            // JSON stays `name: set?`; the text says where each one is.
            let map: std::collections::BTreeMap<_, _> = status
                .iter()
                .map(|(name, source)| (name.clone(), source.is_some_and(SecretSource::readable)))
                .collect();
            emit(json, &map, |_| {
                let mut locked = false;
                for (name, source) in &status {
                    match source {
                        Some(SecretSource::LockedKeyring) => {
                            locked = true;
                            println!("{name:20} saved, but the keyring is locked");
                        }
                        Some(source) => println!("{name:20} set ({})", source.as_str()),
                        None => println!("{name:20} not set"),
                    }
                }
                if locked {
                    eprintln!("Note: {}.", tata_pipeline::KEYRING_LOCKED);
                }
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn skill_command(install: Option<&Path>, json: bool) -> Result<ExitCode> {
    if let Some(dir) = install {
        let root = skill::install(dir)?;
        let files: Vec<_> = skill::FILES.iter().map(|(path, _)| *path).collect();
        emit(
            json,
            &serde_json::json!({ "installed": root.display().to_string(), "files": files }),
            |_| println!("Skill installed at {}", root.display()),
        )?;
    } else {
        let text = skill::text();
        emit(json, &serde_json::json!({ "skill": text }), |_| {
            print!("{text}");
        })?;
    }
    Ok(ExitCode::SUCCESS)
}

async fn update(check_only: bool, json: bool) -> Result<ExitCode> {
    use tata_update::{App, Check};
    let found = tata_update::check(App::Cli, env!("CARGO_PKG_VERSION")).await?;
    let installable = matches!(
        found,
        Check::Available {
            installable: true,
            ..
        }
    );
    if check_only || !installable {
        emit(json, &found, |c| match c {
            Check::UpToDate { current } => println!("TATA {current} is the newest release."),
            Check::Available {
                current,
                latest,
                installable,
            } => {
                println!("TATA {latest} is available (you have {current}).");
                if *installable {
                    println!("Run `tata update` to install it.");
                } else {
                    println!("Download it from {}", tata_update::RELEASES_URL);
                }
            }
        })?;
        return Ok(ExitCode::SUCCESS);
    }
    if !json {
        eprintln!("Installing the newest release…");
    }
    let version = tata_update::install(App::Cli).await?;
    emit(json, &serde_json::json!({ "installed": version }), |_| {
        println!("Installed TATA {version}. Your workspace was not touched.");
    })?;
    Ok(ExitCode::SUCCESS)
}

async fn migrate(
    v1: &std::path::Path,
    root: &std::path::Path,
    dry_run: bool,
    json: bool,
) -> Result<ExitCode> {
    use tata_migrate::{AssignmentOutcome, LibraryOutcome};
    let report = tata_migrate::migrate(v1, root, dry_run, &|line| {
        if !json {
            eprintln!("{line}");
        }
    })
    .await?;
    emit(json, &report, |r| {
        println!();
        if r.dry_run {
            println!("Dry run: nothing was written. Without --dry-run this would:");
        } else {
            println!("Migrated into {}:", root.display());
        }
        for item in &r.library {
            match item.outcome {
                LibraryOutcome::Copied => println!("  + {} {}", item.kind, item.name),
                LibraryOutcome::Renamed => println!(
                    "  + {} {} (the workspace already had a different one under the v1 name)",
                    item.kind, item.name
                ),
                LibraryOutcome::AlreadyThere => {}
            }
            for p in &item.problems {
                println!("      problem: {p}");
            }
        }
        let (mut moved, mut kept, mut regrade) = (0, 0, 0);
        for course in &r.courses {
            for a in &course.assignments {
                match &a.outcome {
                    AssignmentOutcome::Migrated {
                        grades,
                        regrade: again,
                        ..
                    } => {
                        moved += 1;
                        kept += grades;
                        regrade += again.len();
                        for (student, why) in again {
                            println!(
                                "  {}/{} student {student} will be graded again: {why}",
                                course.id, a.id
                            );
                        }
                    }
                    AssignmentOutcome::Skipped { reason } => {
                        println!("  {}/{} {} skipped: {reason}", course.id, a.id, a.name);
                    }
                }
            }
        }
        println!(
            "{moved} assignment(s), {kept} grade(s) {}, {regrade} to grade again.",
            if r.dry_run { "found" } else { "kept" }
        );
        for note in &r.notes {
            println!("Note: {note}");
        }
    })?;
    Ok(ExitCode::SUCCESS)
}

/// Students with a score, by name (ties by id), or by id.
fn scored_in_order(
    students: &[tata_service::StudentStatus],
    by_uid: bool,
) -> Vec<&tata_service::StudentStatus> {
    let mut scored: Vec<_> = students.iter().filter(|s| s.score.is_some()).collect();
    if by_uid {
        scored.sort_by_key(|s| s.student_id);
    } else {
        scored.sort_by_cached_key(|s| (s.name.to_lowercase(), s.student_id));
    }
    scored
}

/// `   7.0 / 10.0          10  Alan Turing  (edited)`: score and points as
/// before, then the student id, then the name.
fn score_line(s: &tata_service::StudentStatus) -> String {
    format!(
        "{:>6.1} / {:<6.1} {:>9}  {}{}",
        s.score.unwrap_or_default(),
        s.max_score.unwrap_or_default(),
        s.student_id,
        s.name,
        if s.edited.is_empty() {
            ""
        } else {
            "  (edited)"
        }
    )
}

/// `token from the keyring`, `token from the environment`, or `token
/// missing`.
fn token_note(source: Option<&str>, set: bool) -> String {
    match (source, set) {
        (Some(source), false) if source == tata_pipeline::SecretSource::LockedKeyring.as_str() => {
            "token saved, but the keyring is locked".to_owned()
        }
        (Some(source), _) => format!("token from the {source}"),
        (None, true) => "token set".to_owned(),
        (None, false) => "token missing".to_owned(),
    }
}

/// Prints `value` as JSON, or as text via `human`.
fn emit<T: Serialize>(json: bool, value: &T, human: impl FnOnce(&T)) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(value)?);
    } else {
        human(value);
    }
    Ok(())
}

fn main() -> ExitCode {
    // Windows gives the main thread 1 MB of stack, which the parser for this
    // many commands outgrows in debug builds; run on a thread with more.
    std::thread::Builder::new()
        .name("tata".to_owned())
        .stack_size(16 * 1024 * 1024)
        .spawn(cli_main)
        .map_or(ExitCode::FAILURE, |thread| {
            thread.join().unwrap_or(ExitCode::FAILURE)
        })
}

fn cli_main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    // `tata … | head` closes stdout early; exit quietly instead of panicking.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = info
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| info.payload().downcast_ref::<&str>().copied())
            .unwrap_or_default();
        if message.contains("failed printing to stdout") && message.contains("Broken pipe") {
            std::process::exit(0);
        }
        default_hook(info);
    }));
    let cli = Cli::parse();
    let json = cli.json;
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(dispatch(cli)) {
        Ok(code) => code,
        Err(err) => {
            if json {
                println!("{}", serde_json::json!({"error": format!("{err:#}")}));
            } else {
                eprintln!("error: {err:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn print_sync(target: AssignmentKey, s: &tata_service::RubricSync) {
    use tata_service::SyncState;
    let list = |title: &str, changes: &[tata_service::RubricChange]| {
        if !changes.is_empty() {
            println!("{title}:");
            for c in changes {
                let kind = if c.structural { "scores" } else { "wording" };
                println!("  {} — {} ({kind})", c.criterion, c.what);
            }
        }
    };
    match s.state {
        SyncState::NotLinked => {
            if let Some(name) = &s.library_rubric {
                println!(
                    "Canvas no longer has this assignment's rubric. 'tata rubric push {target}' shows what it would send; add --yes to send '{name}' again."
                );
            } else {
                println!("Not linked to a Canvas rubric: import or publish first.");
            }
            return;
        }
        SyncState::InSync => println!(
            "'{}' matches Canvas rubric {}.",
            s.library_rubric.as_deref().unwrap_or_default(),
            s.canvas_rubric.unwrap_or_default()
        ),
        _ => {}
    }
    list("Changed on Canvas", &s.canvas_changes);
    list("Changed here", &s.local_changes);
    match s.state {
        SyncState::CanvasChanged => println!("Take Canvas's: tata rubric pull {target}"),
        SyncState::LocalChanged => println!("Send yours: tata rubric push {target}"),
        SyncState::BothChanged => println!(
            "Both changed: tata rubric pull {target} keeps Canvas's, tata rubric push {target} keeps yours"
        ),
        _ => {}
    }
    if !s.also_used_by.is_empty() {
        println!("Also graded with it: {}", s.also_used_by.join(", "));
    }
    if !s.shares_descriptions {
        println!("Descriptions stay private (publish.sync_descriptions is off).");
    }
}

fn print_import(d: &tata_service::RubricImport) {
    println!(
        "Saved as library rubric '{}'; the assignment grades with it.",
        d.saved_as
    );
    if !d.filled.is_empty() {
        println!("The model wrote notes for: {}", d.filled.join(", "));
    }
    if !d.without_notes.is_empty() {
        println!("Still without notes: {}", d.without_notes.join(", "));
    }
    for note in &d.notes {
        println!("note: {note}");
    }
}

/// What to do about a rubric on Canvas, as a command to run.
fn print_rubric_hint(target: AssignmentKey, info: &tata_service::CanvasRubricInfo) {
    match info.suggestion {
        tata_service::RubricSuggestion::Import => println!(
            "Canvas has the rubric '{}' for this assignment: tata rubric import {target}",
            info.title
        ),
        tata_service::RubricSuggestion::Link => println!(
            "This rubric matches '{}' on Canvas: tata rubric link {target}",
            info.title
        ),
        tata_service::RubricSuggestion::None => {}
    }
}

/// `12345` (a course) or `12345/67890` (an assignment of it).
fn course_or_assignment(target: &str) -> anyhow::Result<(u64, Option<AssignmentKey>)> {
    if target.contains('/') {
        let key: AssignmentKey = target.parse().map_err(|e: String| anyhow::anyhow!(e))?;
        return Ok((key.course_id, Some(key)));
    }
    let id = target.trim().parse().map_err(|_| {
        anyhow::anyhow!("expected a course id or <course id>/<assignment id>, got '{target}'")
    })?;
    Ok((id, None))
}

fn print_quiz_publish(target: AssignmentKey, r: &tata_service::QuizPublishReport) {
    for note in &r.scaled {
        println!("Scaled: {note}.");
    }
    for (name, why) in &r.skipped {
        println!("Skipped {name}: {why}.");
    }
    if let Some(sent) = r.sent {
        println!("Sent {sent} student(s)' question scores; Canvas totals each attempt.");
        for (name, why) in &r.failed {
            println!("Failed {name}: {why}");
        }
        return;
    }
    let questions = r.rows.len();
    println!(
        "Dry run: {questions} question score(s) for {} student(s). Nothing was sent.",
        r.students
    );
    if r.students > 0 {
        println!(
            "Send: tata quiz publish {target} --yes --plan {}",
            r.plan_id
        );
    }
}

fn print_question(q: &tata_service::QuestionReview) {
    let versions = if q.versions.len() == 1 {
        String::new()
    } else {
        format!(" ({} versions)", q.versions.len())
    };
    println!("{}{versions}", q.label);
    if q.graded_by.is_empty() {
        println!(
            "No rubric criterion names this question (question = \"{}\").",
            q.label
        );
    }
    for s in &q.students {
        let ratings: Vec<String> = s
            .criteria
            .iter()
            .map(|c| format!("{} {}", c.name, c.rating))
            .collect();
        let mark = if s.reviewed { "✓" } else { " " };
        println!(
            "\n{mark} {} ({}){}{}",
            s.name,
            s.student_id,
            if q.versions.len() > 1 {
                format!(" · version {}", s.item_id)
            } else {
                String::new()
            },
            if ratings.is_empty() {
                " · not graded".to_owned()
            } else {
                format!(" · {}", ratings.join(", "))
            }
        );
        let answer = s.answer.as_deref().unwrap_or("(no answer)");
        for line in answer.lines() {
            println!("    {line}");
        }
    }
}

fn print_participation(p: &tata_service::Participation) {
    println!(
        "{}{}",
        p.key,
        p.topic
            .as_deref()
            .map_or_else(String::new, |t| format!("  {t}"))
    );
    let mut asks = Vec::new();
    if p.required_posts > 0 {
        asks.push(format!("{} post(s)", p.required_posts));
    }
    if p.required_replies > 0 {
        asks.push(format!("{} reply(ies)", p.required_replies));
    }
    if asks.is_empty() {
        println!("No requirements set (discussion.required_posts / required_replies).");
    } else {
        let words = if p.min_words > 0 {
            format!(", each at least {} words", p.min_words)
        } else {
            String::new()
        };
        println!("Asks for {}{words}.", asks.join(" and "));
    }
    println!(
        "{:>10}  {:<28} {:>5} {:>7} {:>6} {:>4} {:>8}  meets",
        "id", "student", "posts", "replies", "words", "late", "received"
    );
    for s in &p.students {
        let counted = |n: u32, c: u32| {
            if n == c {
                n.to_string()
            } else {
                format!("{c}/{n}")
            }
        };
        println!(
            "{:>10}  {:<28} {:>5} {:>7} {:>6} {:>4} {:>8}  {}",
            s.student_id,
            s.name,
            counted(s.posts, s.counted_posts),
            counted(s.replies, s.counted_replies),
            s.words,
            s.late,
            s.replies_received,
            match s.meets {
                Some(true) => "yes",
                Some(false) => "NO",
                None => "-",
            }
        );
    }
}

/// `  [discussion]` or `  [quiz]`; nothing for a plain assignment.
fn kind_tag(source: tata_service::WorkSource) -> String {
    match source {
        tata_service::WorkSource::Assignment => String::new(),
        other => format!("  [{}]", other.label()),
    }
}

fn print_assignment(s: &tata_service::AssignmentStatus) {
    println!("{} ({}){}", s.name, s.key, kind_tag(s.source));
    let g = &s.grading;
    println!(
        "rubric {} · model {} · prompts {}",
        g.rubric.as_deref().unwrap_or("—"),
        g.provider.as_deref().unwrap_or("—"),
        g.prompts.join("+")
    );
    if let Some(info) = &g.canvas_rubric {
        print_rubric_hint(s.key, info);
    }
    if let Some(who) = &s.running_in {
        println!("running now in: {who}");
    }
    match s.grades_hidden {
        Some(hidden) => println!("{}", visibility_line(hidden)),
        None => println!("visibility: unknown (Canvas could not be read)"),
    }
    let mark = |x: &StageState| match x {
        StageState::Pending => "·",
        StageState::Done { .. } => "✓",
        StageState::Failed { .. } => "✗",
    };
    for st in &s.students {
        println!(
            "{:>9}  {:<30} {}  convert {}  grade {}  {}{}{}",
            st.student_id,
            st.name,
            if !st.submitted {
                "missing"
            } else if st.late {
                "late   "
            } else {
                "on time"
            },
            mark(&st.converted),
            mark(&st.graded),
            st.score
                .map_or_else(|| "—".to_owned(), |v| format!("{v:.1}")),
            if st.edited.is_empty() {
                ""
            } else {
                " (edited)"
            },
            if st.reviewed { " (reviewed)" } else { "" }
        );
        for (label, state) in [("convert", &st.converted), ("grade", &st.graded)] {
            if let Some(note) = warnings_note(state) {
                println!("           {label} {note}");
            }
        }
    }
}

/// The warning note for one stage, limited to the first few details.
fn warnings_note(state: &StageState) -> Option<String> {
    const SHOWN: usize = 3;
    let StageState::Done { warnings } = state else {
        return None;
    };
    if warnings.is_empty() {
        return None;
    }
    let shown: Vec<&str> = warnings.iter().take(SHOWN).map(String::as_str).collect();
    let more = if warnings.len() > SHOWN {
        format!(" (+{} more)", warnings.len() - SHOWN)
    } else {
        String::new()
    };
    Some(format!(
        "{} warning(s): {}{more}",
        warnings.len(),
        shown.join("; ")
    ))
}

fn print_submissions(rows: &[SubmissionRow]) {
    println!(
        "{:>9}  {:<28} {:<10} {:<8} {:>8} {:>7} {:>7} {:>6}",
        "student", "name", "submitted", "status", "late sec", "deduct", "content", "final"
    );
    for r in rows {
        println!("{}", submission_line(r));
    }
}

fn submission_line(r: &SubmissionRow) -> String {
    format!(
        "{:>9}  {:<28} {:<10} {:<8} {:>8} {:>7} {:>7} {:>6}{}",
        r.student_id,
        r.name,
        r.submitted_at
            .as_deref()
            .map_or("—", |at| at.get(..10).unwrap_or(at)),
        r.status,
        r.seconds_late,
        format!("{:.1}", r.points_deducted),
        points(r.content_score),
        points(r.final_score),
        if r.not_fetched { "  not fetched" } else { "" },
    )
}

fn points(value: Option<f64>) -> String {
    value.map_or_else(|| "—".to_owned(), |v| format!("{v:.1}"))
}

/// `Ada Lovelace (10): status none → late, late seconds 0 → 86400`
fn describe(before: &SubmissionRow, status: &str, seconds: Option<u64>) -> String {
    let mut parts = vec![format!("status {} → {status}", before.status)];
    if let Some(seconds) = seconds {
        parts.push(format!("late seconds {} → {seconds}", before.seconds_late));
    }
    format!(
        "{} ({}): {}",
        before.name,
        before.student_id,
        parts.join(", ")
    )
}

fn print_change(c: &SubmissionStatusChange) {
    println!("{}", change_text(c));
}

fn change_text(c: &SubmissionStatusChange) -> String {
    format!(
        "{} ({}): status {} → {}, late seconds {} → {}, deduct {:.1} → {:.1} (verified)",
        c.before.name,
        c.student_id,
        c.before.status,
        c.after.status,
        c.before.seconds_late,
        c.after.seconds_late,
        c.before.points_deducted,
        c.after.points_deducted
    )
}

/// Whole seconds in `days`, or `None` when the value is not finite, negative,
/// or overflows a `Duration` (which would otherwise panic).
fn days_to_seconds(days: f64) -> Option<u64> {
    std::time::Duration::try_from_secs_f64(days * 86_400.0)
        .ok()
        .map(|d| d.as_secs())
}

fn check_days(status: StatusArg, days: Option<f64>) -> Result<()> {
    match (status, days) {
        (_, None) => Ok(()),
        (StatusArg::Late, Some(days)) if days_to_seconds(days).is_some() => Ok(()),
        (StatusArg::Late, Some(days)) if !days.is_finite() => {
            anyhow::bail!("--days must be a finite number")
        }
        (StatusArg::Late, Some(days)) if days < 0.0 => anyhow::bail!("--days cannot be negative"),
        (StatusArg::Late, Some(_)) => anyhow::bail!("--days is too large"),
        (_, Some(_)) => anyhow::bail!("--days only applies to 'late'"),
    }
}

fn show(value: &serde_json::Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

/// Reads `uid,status[,days]` rows. A first line whose first column is a
/// header name (`uid`, `id`, `student`, `student_id`, `user_id`) is skipped;
/// anything else must start with a student id, so a typo is an error, not a
/// header.
fn read_late_csv(path: &Path) -> Result<Vec<StatusRequest>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(tata_service::parse_status_csv(&text)?)
}

/// Why a confirmed send went out empty because the students it was meant
/// for were held back (not gradeable, graded on Canvas by hand, or, for one
/// named student, not markable as missing). `None` when something was sent,
/// or nothing needed sending.
fn refused_send(r: &tata_service::PublishReport, one_student: bool) -> Option<String> {
    if r.dry_run || r.outcome.is_none() || !r.grades.is_empty() || !r.mark_missing.is_empty() {
        return None;
    }
    let mut why: Vec<String> = r
        .skipped
        .iter()
        .map(|(who, why)| format!("{who}: {why}"))
        .collect();
    why.extend(r.hand_graded.iter().map(|h| {
        format!(
            "{}: graded on Canvas by hand ({}); --overwrite replaces it",
            h.name, h.canvas
        )
    }));
    why.extend(r.placeholders.iter().map(|p| {
        format!(
            "{}: Canvas {} for an ungraded submission; --overwrite --student {} replaces it",
            p.name, p.canvas, p.student_id
        )
    }));
    if one_student {
        why.extend(
            r.not_marked
                .iter()
                .map(|(who, why)| format!("{who}: not marked missing, {why}")),
        );
    }
    (!why.is_empty()).then(|| format!("nothing was sent ({})", why.join("; ")))
}

/// After a send: how many posted rows students can and cannot see, and
/// what the operator still has to do in Canvas.
fn print_released(r: &tata_service::PublishReport, o: &tata_service::PublishOutcome) {
    println!(
        "visibility: {} posted, {} hidden from students, {} visible to students",
        o.posted,
        o.hidden,
        o.visible_ids.len()
    );
    if o.hidden > 0 {
        println!(
            "release the {} hidden grade(s) in Canvas after review (post the assignment's \
             grades in the gradebook)",
            o.hidden
        );
    }
    if !o.visible_ids.is_empty() {
        let names: Vec<String> = o
            .visible_ids
            .iter()
            .map(|id| {
                r.grades
                    .iter()
                    .find(|g| g.student_id == *id)
                    .map_or_else(|| id.to_string(), |g| format!("{} ({id})", g.name))
            })
            .collect();
        println!("students can already see: {}", names.join(", "));
    }
}

/// The one line that says whether students can see an assignment's grades.
const fn visibility_line(hidden: bool) -> &'static str {
    if hidden {
        "visibility: held (students see grades once you run `tata grades release`)"
    } else {
        "visibility: VISIBLE — grades post automatically: students will see them immediately \
         (`tata grades hold` keeps them back)"
    }
}

/// The command-line flags that select a publish plan, e.g.
/// ` --student 10 --overwrite`.
fn publish_flags(options: &PublishOptions) -> String {
    let mut flags: Vec<String> = options
        .student
        .map(|student| format!("--student {student}"))
        .into_iter()
        .collect();
    for (on, flag) in [
        (options.ungraded_only, "--ungraded-only"),
        (options.no_rubric, "--no-rubric"),
        (options.overwrite, "--overwrite"),
        (options.no_mark_missing, "--no-mark-missing"),
        (options.replace_rubric, "--replace-rubric"),
        (options.quiz_total, "--quiz-total"),
    ] {
        if on {
            flags.push(flag.to_owned());
        }
    }
    if flags.is_empty() {
        String::new()
    } else {
        format!(" {}", flags.join(" "))
    }
}

/// `assignment 12345/67890`, `course 12345`, or `the workspace`.
fn level_name(level: SettingsLevel) -> String {
    match level {
        SettingsLevel::Workspace => "the workspace".to_owned(),
        SettingsLevel::Course { course_id } => format!("course {course_id}"),
        SettingsLevel::Assignment {
            course_id,
            assignment_id,
        } => format!("assignment {course_id}/{assignment_id}"),
    }
}

/// One line for `config reset`: what was removed where, and what applies
/// now.
/// One line confirming `config set` (`was_set` is `None`) or `config reset`.
fn change_line(field: &str, was_set: Option<bool>, view: &tata_service::SettingsView) -> String {
    let now = field
        .split_once('.')
        .and_then(|(section, key)| view.effective.get(section)?.get(key))
        .map_or_else(|| "nothing".to_owned(), ToString::to_string);
    let Some(was_set) = was_set else {
        return format!("Set {field} = {now} at {}.", level_name(view.level));
    };
    if was_set {
        let from = if view.level == SettingsLevel::Workspace {
            "the default"
        } else {
            "from the level above"
        };
        format!(
            "Removed {field} from {}; now {now} ({from}).",
            level_name(view.level)
        )
    } else {
        format!(
            "{field} was not set at {}; it stays {now}.",
            level_name(view.level)
        )
    }
}

fn print_settings(view: &tata_service::SettingsView) {
    let Some(sections) = view.effective.as_object() else {
        return;
    };
    for (section, fields) in sections {
        let Some(fields) = fields.as_object() else {
            continue;
        };
        println!("[{section}]");
        for (key, value) in fields {
            let name = format!("{section}.{key}");
            let mark = if view.set_here.contains(&name) {
                "  (set here)"
            } else {
                ""
            };
            println!("  {key} = {value}{mark}");
        }
    }
    for issue in &view.issues {
        println!("warning: {issue}");
    }
}

fn print_grade(g: &tata_service::GradeView) {
    println!("{} — {:.1} / {:.1}", g.name, g.total, g.max);
    for c in &g.criteria {
        let edit = c
            .edit
            .as_ref()
            .map_or_else(String::new, |e| format!("  (edited via {})", e.source));
        println!(
            "\n[{}] {}  {:.1}/{}  {}{edit}",
            c.criterion,
            c.name,
            c.points,
            tata_core::rubric::fmt_pts(c.max_points),
            c.rating
        );
        if let Some(f) = &c.feedback {
            println!("  feedback: {f}");
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one flat arm per subcommand")]
async fn dispatch(cli: Cli) -> Result<ExitCode> {
    let root = workspace_root(cli.workspace);
    let json = cli.json;
    match cli.command {
        Command::Init { canvas } => {
            let ws = Workspace::init(&root)?;
            if let Some(url) = canvas {
                let mut file = TomlFile::open(root.join("tata.toml"))?;
                file.set("canvas", "base_url", url.trim())?;
                file.save()?;
            }
            let root = ws.root().display().to_string();
            emit(json, &serde_json::json!({ "workspace": root }), |_| {
                println!("Workspace ready at {root}");
            })?;
        }
        Command::Update { check } => return update(check, json).await,
        Command::Skill { install } => return skill_command(install.as_deref(), json),
        Command::Secret { action } => return secret(&root, action, json),
        Command::Model { action } => return model(&root, action, json).await,
        Command::Migrate { v1, dry_run } => {
            return migrate(&v1, &root, dry_run, json).await;
        }
        Command::Status { target: None } => {
            let status = open(&root, Source::Cli)?.workspace_status()?;
            emit(json, &status, |s| {
                println!("Workspace {}", s.root);
                println!(
                    "Canvas: {} ({})",
                    s.canvas_url.as_deref().unwrap_or("not set"),
                    token_note(s.canvas_token_source.as_deref(), s.canvas_token_set)
                );
                for course in &s.courses {
                    println!("{:>8}  {}", course.id, course.name);
                    for a in &course.assignments {
                        println!("          {}  {}{}", a.key, a.name, kind_tag(a.source));
                    }
                }
            })?;
        }
        Command::Status {
            target: Some(target),
        } => {
            let service = open(&root, Source::Cli)?;
            for issue in service.settings_issues(target)? {
                eprintln!("warning: {issue}");
            }
            let mut status = service.assignment_status(target)?;
            status.grades_hidden = match service.grades_hidden(target).await {
                Ok(hidden) => Some(hidden),
                Err(e) => {
                    eprintln!("warning: cannot read grade visibility from Canvas: {e}");
                    None
                }
            };
            emit(json, &status, print_assignment)?;
        }
        Command::Progress { course } => {
            let progress = open(&root, Source::Cli)?.course_progress(course)?;
            emit(json, &progress, |p| {
                println!("{} ({})", p.name, p.course_id);
                for a in &p.assignments {
                    let mean = match (a.mean, a.max_score) {
                        (Some(mean), Some(max)) => {
                            format!("  mean {mean:.1}/{}", tata_core::rubric::fmt_pts(max))
                        }
                        _ => String::new(),
                    };
                    let failed = match a.failed {
                        0 => String::new(),
                        n => format!("  {n} failed"),
                    };
                    println!(
                        "{:>16}  {:<30} submitted {}  graded {}  reviewed {}  sent {}{mean}{failed}",
                        a.key.to_string(),
                        a.name,
                        a.submitted,
                        a.graded,
                        a.reviewed,
                        a.sent
                    );
                }
            })?;
        }
        Command::Courses { all } => {
            let courses = open(&root, Source::Cli)?.canvas_courses(all).await?;
            emit(json, &courses, |list| {
                for c in list {
                    let note = if c.teaching { "" } else { "  (student)" };
                    println!("{:>8}  {}{note}", c.id, c.name);
                }
            })?;
        }
        Command::Assignments { course, filter } => {
            let service = open(&root, Source::Cli)?;
            let list = if filter.is_set() {
                service
                    .find_canvas_assignments(course, &filter.into_filter())
                    .await?
            } else {
                service.canvas_assignments(course).await?
            };
            emit(json, &list, |list| {
                for a in list {
                    println!(
                        "{:>8}  {}  ({}){}{}",
                        a.id,
                        a.name,
                        a.due_at.as_deref().unwrap_or("no due date"),
                        kind_tag(a.source),
                        if a.imported { "  [imported]" } else { "" }
                    );
                }
            })?;
        }
        Command::Import {
            targets,
            filter,
            yes,
        } => {
            let request = import_request(&targets, &filter)?;
            let service = open(&root, Source::Cli)?;
            let targets = match request {
                ImportRequest::Keys(keys) => keys,
                ImportRequest::Find(course) => {
                    let found = service
                        .find_canvas_assignments(course, &filter.into_filter())
                        .await?;
                    eprintln!("{} match(es):", found.len());
                    for a in &found {
                        eprintln!("  {course}/{}  {}", a.id, a.name);
                    }
                    import_matches(course, &found, yes)?
                }
            };
            let mut done = Vec::new();
            for key in targets {
                done.push(service.import_assignment(key).await?);
            }
            emit(json, &done, |list| {
                for a in list {
                    println!("+ {}  {}{}", a.key, a.name, kind_tag(a.source));
                }
            })?;
        }
        Command::Rename { target, name } => {
            let service = open(&root, Source::Cli)?;
            match course_or_assignment(&target)? {
                (_, Some(key)) => service.rename_assignment(key, &name)?,
                (id, None) => service.rename_course(id, &name)?,
            }
            emit(
                json,
                &serde_json::json!({ "target": target, "name": name.trim() }),
                |_| {
                    println!("Renamed {target} to '{}'.", name.trim());
                },
            )?;
        }
        Command::Remove { target } => {
            let service = open(&root, Source::Cli)?;
            let moved = match course_or_assignment(&target)? {
                (_, Some(key)) => service.remove_assignment(key)?,
                (id, None) => service.remove_course(id)?,
            };
            emit(
                json,
                &serde_json::json!({ "target": target, "moved_to": moved }),
                |_| {
                    println!("Removed {target}; import it again to get it back.");
                    println!("Its files are in {}.", moved.display());
                },
            )?;
        }
        Command::Setup {
            target,
            rubric,
            provider,
            prompts,
            max_parallel,
            visual,
        } => {
            let service = open(&root, Source::Cli)?;
            let patch = SettingsPatch {
                rubric,
                provider,
                prompts,
                max_parallel,
                visual_evaluation: visual,
            };
            let changed = patch.rubric.is_some()
                || patch.provider.is_some()
                || patch.prompts.is_some()
                || patch.max_parallel.is_some()
                || patch.visual_evaluation.is_some();
            let setup = if changed {
                service.set_grading_setup(target, &patch)?
            } else {
                service.grading_setup(target)?
            };
            emit(json, &setup, |g| {
                println!("rubric:      {}", g.rubric.as_deref().unwrap_or("—"));
                println!("model:       {}", g.provider.as_deref().unwrap_or("—"));
                println!("prompts:     {}", g.prompts.join(", "));
                println!("parallel:    {}", g.max_parallel);
                println!("visual eval: {}", g.visual_evaluation);
                if let Some(info) = &g.canvas_rubric {
                    print_rubric_hint(target, info);
                }
                if !g.missing.is_empty() {
                    println!("still needed: {}", g.missing.join(", "));
                }
            })?;
        }
        Command::Run {
            target,
            stages,
            force,
            student,
            unscored,
        } => {
            let service = open(&root, Source::Cli)?;
            let stages: Vec<StageName> = stages.into_iter().map(Into::into).collect();
            for issue in service.settings_issues(target)? {
                eprintln!("warning: {issue}");
            }
            if (force || unscored || !student.is_empty())
                && !(stages.is_empty() || stages.contains(&StageName::Grade))
            {
                eprintln!(
                    "warning: --force, --student, and --unscored only apply to the grade stage, \
                     which is not in this run"
                );
            }
            let summaries = run(
                &service,
                target,
                &stages,
                RunOptions {
                    force,
                    students: student,
                    unscored,
                    ..RunOptions::default()
                },
                json,
            )
            .await?;
            let failed = summaries.iter().any(|s| s.failed > 0);
            emit(json, &summaries, |_| {
                if failed {
                    eprintln!("Some students failed; run again to retry only those.");
                }
            })?;
            if failed {
                return Ok(ExitCode::from(3));
            }
        }
        Command::Submission { target, student } => {
            let view = open(&root, Source::Cli)?.submission(target, student)?;
            emit(json, &view, |v| println!("{}", v.markdown))?;
        }
        Command::Submissions { target } => {
            let rows = open(&root, Source::Cli)?.submissions(target).await?;
            emit(json, &rows, |rows| print_submissions(rows))?;
        }
        Command::Discussions { course } => {
            let list = open(&root, Source::Cli)?.canvas_discussions(course).await?;
            emit(json, &list, |list| {
                for t in list {
                    let mut notes = Vec::new();
                    if let Some(a) = t.assignment_id {
                        notes.push(format!("graded as {course}/{a}"));
                    }
                    if t.group {
                        notes.push("group".to_owned());
                    }
                    if !t.published {
                        notes.push("unpublished".to_owned());
                    }
                    // The assignment that grades it is named once, above.
                    for key in t
                        .used_by
                        .iter()
                        .filter(|k| Some(k.assignment_id) != t.assignment_id)
                    {
                        notes.push(format!("used by {key}"));
                    }
                    let notes = if notes.is_empty() {
                        String::new()
                    } else {
                        format!("  [{}]", notes.join(", "))
                    };
                    println!("{:>8}  {}{notes}", t.id, t.title);
                }
            })?;
        }
        Command::Quiz {
            action:
                QuizAction::Publish {
                    target,
                    yes,
                    plan,
                    student,
                },
        } => {
            let service = open(&root, Source::Cli)?;
            let options = tata_service::QuizPublishOptions {
                confirm: yes,
                plan_id: plan,
                student,
            };
            let report = service.publish_quiz_questions(target, &options).await?;
            emit(json, &report, |r| print_quiz_publish(target, r))?;
        }
        Command::Grades { access, target } => {
            let access = match access {
                AccessArg::Hold => tata_service::GradeAccess::Hold,
                AccessArg::Hide => tata_service::GradeAccess::Hide,
                AccessArg::Release => tata_service::GradeAccess::Release,
            };
            let report = open(&root, Source::Cli)?
                .set_grade_access(target, access)
                .await?;
            emit(json, &report, |r| println!("{}", r.message))?;
        }
        Command::Quiz {
            action: QuizAction::Question { target, label },
        } => {
            let service = open(&root, Source::Cli)?;
            let review = service.question_review(target, &label)?;
            emit(json, &review, print_question)?;
        }
        Command::Quiz {
            action:
                QuizAction::Answer {
                    target,
                    label,
                    text,
                    version,
                },
        } => {
            let service = open(&root, Source::Cli)?;
            let key = service.set_quiz_answer(target, &label, version.as_deref(), &text)?;
            emit(json, &key, |k| {
                if k.missing.is_empty() {
                    println!("Saved. Every question has a reference answer.");
                } else {
                    println!("Saved. Still without one: {}", k.missing.join(", "));
                }
            })?;
        }
        Command::Quiz {
            action: QuizAction::Key { target },
        } => {
            let service = open(&root, Source::Cli)?;
            let key = service.quiz_key(target)?;
            emit(json, &key, |k| {
                if k.created {
                    println!("Wrote {} with every answer blank; fill it in.", k.path);
                } else {
                    println!("{}", k.path);
                }
                if k.missing.is_empty() {
                    println!("Every question has a reference answer.");
                } else {
                    println!(
                        "No reference yet (graded from the rubric alone): {}",
                        k.missing.join(", ")
                    );
                }
            })?;
        }
        Command::Quiz {
            action: QuizAction::Import { target, file },
        } => {
            let service = open(&root, Source::Cli)?;
            let imported = service.import_quiz_report(target, &file)?;
            emit(json, &imported, |q| {
                println!(
                    "{}: {} student(s), {} question(s), {} blank answer(s).",
                    q.key,
                    q.students,
                    q.questions.len(),
                    q.blank_answers
                );
                for question in &q.questions {
                    let points = question.points.map_or_else(String::new, |p| {
                        format!(", {} pts", tata_core::rubric::fmt_pts(p))
                    });
                    println!(
                        "  {}: {} version(s){points}",
                        question.label, question.variants
                    );
                }
                println!("Next: tata run {} --stages convert,grade,score", q.key);
            })?;
        }
        Command::Discussion { action } => {
            let service = open(&root, Source::Cli)?;
            let info = match action {
                DiscussionAction::Import { course, topic } => {
                    service.import_topic(course, topic).await?
                }
                DiscussionAction::Link { target, topic } => {
                    service.link_discussion(target, Some(topic)).await?
                }
                DiscussionAction::Unlink { target } => {
                    service.link_discussion(target, None).await?
                }
                DiscussionAction::Participation { target } => {
                    let p = service.participation(target)?;
                    emit(json, &p, print_participation)?;
                    return Ok(ExitCode::SUCCESS);
                }
                DiscussionAction::Thread { target, student } => {
                    let text = service.discussion_thread(target, student)?;
                    emit(json, &text, |t| println!("{t}"))?;
                    return Ok(ExitCode::SUCCESS);
                }
            };
            emit(json, &info, |a| {
                println!("{}  {}{}", a.key, a.name, kind_tag(a.source));
                println!("Run fetch to read the students' work again.");
            })?;
        }
        Command::Late { action } => match action {
            LateAction::Set {
                target,
                uid,
                status,
                days,
                yes,
            } => {
                check_days(status, days)?;
                let seconds = days.and_then(days_to_seconds);
                let service = open(&root, Source::Cli)?;
                let rows = service.submissions(target).await?;
                let before = rows
                    .iter()
                    .find(|row| row.student_id == uid)
                    .ok_or_else(|| {
                        anyhow::anyhow!("student {uid} is not in this assignment's submissions")
                    })?;
                let plan = serde_json::json!({
                    "dry_run": !yes,
                    "student_id": uid,
                    "before": before,
                    "status": status.as_str(),
                    "seconds_late_override": seconds,
                });
                if !yes {
                    emit(json, &plan, |_| {
                        println!("{}", describe(before, status.as_str(), seconds));
                        println!("dry run: nothing sent. Re-run with --yes to send.");
                    })?;
                    return Ok(ExitCode::SUCCESS);
                }
                let change = service
                    .set_submission_status(target, uid, status.as_str(), days)
                    .await?;
                emit(json, &change, print_change)?;
            }
            LateAction::Apply { target, csv, yes } => {
                let service = open(&root, Source::Cli)?;
                let requests = read_late_csv(&csv)?;
                let batch = service
                    .set_submission_statuses(target, &requests, yes)
                    .await?;
                emit(json, &batch, |batch| {
                    if batch.dry_run {
                        for p in &batch.previews {
                            let seconds = p.request.days.and_then(days_to_seconds);
                            println!("{}", describe(&p.before, &p.request.status, seconds));
                        }
                        println!("{} row(s); nothing sent.", batch.previews.len());
                        println!("dry run: re-run with --yes to send.");
                    } else {
                        for change in &batch.changes {
                            print_change(change);
                        }
                        println!(
                            "{} student(s) updated; Canvas re-read and verified.",
                            batch.changes.len()
                        );
                    }
                })?;
            }
        },
        Command::Prompt { action } => {
            let service = open(&root, Source::Cli)?;
            let prompt = match action {
                PromptAction::Show { name } => service.prompt(&name)?,
                PromptAction::Save { name, file } => {
                    let text = std::fs::read_to_string(&file)
                        .with_context(|| format!("cannot read {}", file.display()))?;
                    service.save_prompt(&name, &text)?
                }
            };
            emit(json, &prompt, |p| print!("{}", p.text))?;
        }
        Command::Library { action } => {
            let service = open(&root, Source::Cli)?;
            match action {
                LibraryAction::List => {}
                LibraryAction::Rename { kind, from, to } => {
                    service.rename_library_item(kind.kind(), &from, &to)?;
                }
                LibraryAction::Delete { kind, name } => {
                    service.delete_library_item(kind.kind(), &name)?;
                }
            }
            let status = service.workspace_status()?;
            emit(json, &status, |s| {
                println!("rubrics: {}", s.rubrics.join(", "));
                println!("prompts: {}", s.prompts.join(", "));
                println!("models:  {}", s.providers.join(", "));
            })?;
        }
        Command::Config { action } => {
            let service = open(&root, Source::Cli)?;
            // Set and reset confirm in one line; `config show` prints
            // everything.
            let mut changed: Option<(String, Option<bool>)> = None;
            let view = match action {
                ConfigAction::Show { target, at } => {
                    service.settings_at(at.level(target.as_deref())?)?
                }
                ConfigAction::Set { args, at } => {
                    let (target, rest) = split_target(&args);
                    let [field, value] = rest else {
                        anyhow::bail!(
                            "expected [TARGET] FIELD VALUE, e.g. `tata config set \
                                       12345/67890 grading.provider basalt`"
                        );
                    };
                    // Text that is not JSON (e.g. `coding`) is a string.
                    let value = serde_json::from_str(value)
                        .unwrap_or_else(|_| serde_json::Value::String(value.clone()));
                    changed = Some((field.trim().to_owned(), None));
                    service.set_setting(at.level(target)?, field, Some(&value))?
                }
                ConfigAction::Reset { args, at } => {
                    let (target, rest) = split_target(&args);
                    let [field] = rest else {
                        anyhow::bail!(
                            "expected [TARGET] FIELD, e.g. `tata config reset \
                                       12345/67890 grading.provider`"
                        );
                    };
                    let level = at.level(target)?;
                    let was_set = service
                        .settings_at(level)?
                        .set_here
                        .iter()
                        .any(|name| name == field.trim());
                    changed = Some((field.trim().to_owned(), Some(was_set)));
                    service.set_setting(level, field, None)?
                }
            };
            match changed {
                Some((field, was_set)) => emit(json, &view, |v| {
                    println!("{}", change_line(&field, was_set, v));
                    for issue in &v.issues {
                        println!("warning: {issue}");
                    }
                })?,
                None => emit(json, &view, print_settings)?,
            }
        }
        Command::Log { target } => {
            let lines = open(&root, Source::Cli)?.submission_changes(target)?;
            emit(json, &lines, |lines| {
                if lines.is_empty() {
                    println!("No submission status changes recorded.");
                }
                for l in lines {
                    println!(
                        "{:>10}  {:<4} {:>7}  {:<12} {} → {}",
                        l.at,
                        l.source,
                        l.student_id,
                        l.field,
                        show(&l.old),
                        show(&l.new)
                    );
                }
            })?;
        }
        Command::Grade {
            target,
            student,
            force,
        } => {
            let service = open(&root, Source::Cli)?;
            if force {
                run(
                    &service,
                    target,
                    &[StageName::Grade],
                    RunOptions {
                        force: true,
                        student: Some(student),
                        ..RunOptions::default()
                    },
                    json,
                )
                .await?;
            }
            let view = service.grade(target, student)?;
            emit(json, &view, print_grade)?;
        }
        Command::Override {
            target,
            student,
            criterion,
            rating,
            feedback,
            clear,
        } => {
            let request = OverrideRequest {
                criterion,
                rating,
                feedback,
                clear,
            };
            let view = open(&root, Source::Cli)?.set_override(target, student, &request)?;
            emit(json, &view, |g| {
                println!("{} — now {:.1} / {:.1}", g.name, g.total, g.max);
            })?;
        }
        Command::Review {
            target,
            students,
            clear,
        } => {
            let service = open(&root, Source::Cli)?;
            let views = students
                .iter()
                .map(|id| service.set_reviewed(target, *id, !clear))
                .collect::<Result<Vec<_>, _>>()?;
            emit(json, &views, |views| {
                for g in views {
                    let state = if g.reviewed {
                        "reviewed"
                    } else {
                        "not reviewed"
                    };
                    println!("{} — {state}", g.name);
                }
            })?;
        }
        Command::Scores { target, by_uid } => {
            let status = open(&root, Source::Cli)?.assignment_status(target)?;
            let scored = scored_in_order(&status.students, by_uid);
            let rows: Vec<_> = scored
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "student_id": s.student_id, "name": s.name, "score": s.score,
                        "max": s.max_score, "edited": !s.edited.is_empty(),
                    })
                })
                .collect();
            emit(json, &rows, |_| {
                for s in &scored {
                    println!("{}", score_line(s));
                }
            })?;
        }
        Command::Rubric { action } => return rubric(&root, json, action).await,
        Command::Similarity {
            target,
            check,
            min,
            template,
            no_template,
        } => {
            let service = open(&root, Source::Cli)?;
            if template.is_some() || no_template {
                service.set_similarity_template(target, template.as_deref())?;
            }
            if check {
                service.check_similarity(target)?;
            }
            let report = service.similarity(target, min)?;
            emit(json, &report, |r| {
                if r.computed_at.is_none() {
                    println!("Not checked yet; run with --check.");
                    return;
                }
                if let Some(t) = &r.template {
                    println!("starter template: {t}");
                }
                println!("{} pair(s) at or above {:.0} %", r.pairs.len(), r.threshold);
                for p in &r.pairs {
                    println!("{:5.1} %  {} ↔ {}", p.score, p.name_a, p.name_b);
                }
            })?;
        }
        Command::Analyze { target } => {
            let service = open(&root, Source::Cli)?;
            let a = service.write_analysis(target)?;
            emit(json, &a, |a| print!("{}", tata_service::analysis_text(a)))?;
        }
        Command::Export { target } => {
            let manifest = open(&root, Source::Cli)?.export_grades(target)?;
            emit(json, &manifest, |m| {
                println!(
                    "Exported {} grade(s) to export/, with grades.csv for a spreadsheet ({} skipped).",
                    m.students, m.skipped
                );
                if m.quiz_questions {
                    println!(
                        "quiz-questions.csv has each question's points and comment, to enter in \
                         Canvas's grader."
                    );
                }
            })?;
        }
        Command::Publish {
            target,
            yes,
            verify_only,
            ungraded_only,
            student,
            no_rubric,
            overwrite,
            no_mark_missing,
            replace_rubric,
            allow_unmuted,
            quiz_total,
        } => {
            let service = open(&root, Source::Cli)?;
            for issue in service.settings_issues(target)? {
                eprintln!("warning: {issue}");
            }
            let mut options = PublishOptions {
                confirm: yes,
                verify_only,
                ungraded_only,
                student,
                no_rubric,
                overwrite,
                no_mark_missing,
                replace_rubric,
                allow_unmuted,
                quiz_total,
                plan_id: None,
            };
            // A send goes out only as the dry run reviewed with these same
            // options (from any front end) showed it.
            if yes {
                let reviewed = service
                    .reviewed_publish_plan(target, &options)?
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no dry run with these options to send yet; run `tata publish \
                             {target}{}` and review it first",
                            publish_flags(&options)
                        )
                    })?;
                options.plan_id = Some(reviewed.plan_id);
            }
            let report = service.publish_grades(target, options).await?;
            emit(json, &report, |r| {
                println!(
                    "{} — {} grade(s) out of {} pts{}",
                    r.key,
                    r.grades.len(),
                    r.points_possible,
                    if verify_only {
                        "  (VERIFY ONLY: nothing sent)"
                    } else if r.dry_run {
                        "  (DRY RUN: nothing sent)"
                    } else {
                        ""
                    }
                );
                println!("{}", visibility_line(r.grades_hidden));
                let nothing_to_post = r.grades.is_empty() && r.mark_missing.is_empty();
                if r.no_rubric {
                    println!("rubric: none (scores only)");
                } else if !nothing_to_post {
                    match (r.existing_rubric, r.replaces_rubric) {
                        (_, Some(old)) => {
                            println!("rubric: create on Canvas, replacing rubric {old}");
                        }
                        (Some(id), None) if r.rubric_mismatch.is_some() => println!(
                            "rubric: Canvas rubric {id} does not match (--replace-rubric or \
                             --no-rubric)"
                        ),
                        (Some(id), None) => println!("rubric: reuse Canvas rubric {id}"),
                        (None, None) => match r.reuses_rubric {
                            Some(id) => println!(
                                "rubric: attach Canvas rubric {id}, which another assignment uses"
                            ),
                            None => println!("rubric: create on Canvas"),
                        },
                    }
                }
                if !r.no_rubric {
                    for c in &r.criteria {
                        let levels: Vec<String> =
                            c.ratings.iter().map(|(l, p)| format!("{l} {p}")).collect();
                        println!("  {} ({} pts): {}", c.name, c.points, levels.join(" / "));
                    }
                }
                let changing = r.grades.iter().filter(|g| g.changes).count();
                println!("{changing} grade(s) differ from Canvas:");
                for g in r.grades.iter().filter(|g| g.changes) {
                    let now = g.current.map_or_else(|| "—".to_owned(), |c| c.to_string());
                    println!("  {:<32} {now} → {}", g.name, g.score);
                }
                if ungraded_only {
                    println!("skipped {} already graded", r.already_graded);
                }
                if !r.mark_missing.is_empty() {
                    println!("mark missing: {}", r.mark_missing.join(", "));
                }
                for (who, why) in &r.not_marked {
                    println!("not marked missing {who}: {why}");
                }
                if !r.placeholders.is_empty() {
                    println!(
                        "kept, Canvas score for an ungraded submission (--overwrite --student \
                         <uid> replaces it):"
                    );
                    for p in &r.placeholders {
                        println!(
                            "  {:<32} {} Canvas {} (TATA {})",
                            p.name, p.student_id, p.canvas, p.planned
                        );
                    }
                }
                if !r.ungraded_submitters.is_empty() {
                    println!(
                        "submitted on Canvas, no local grade (fetch and grade before sending):"
                    );
                    for s in &r.ungraded_submitters {
                        println!(
                            "  {:<32} {} submitted {}",
                            s.name, s.student_id, s.submitted_at
                        );
                    }
                }
                for (who, why) in &r.skipped {
                    println!("skip {who}: {why}");
                }
                if !r.hand_graded.is_empty() {
                    println!("kept, graded on Canvas by hand (--overwrite replaces):");
                    for h in &r.hand_graded {
                        println!("  {:<32} Canvas {} (TATA {})", h.name, h.canvas, h.planned);
                    }
                }
                if !r.late_deductions.is_empty() {
                    println!(
                        "existing late deductions kept: {}",
                        r.late_deductions.join(", ")
                    );
                }
                for note in &r.notes {
                    println!("note: {note}");
                }
                if r.outcome.is_none() && !r.blockers.is_empty() {
                    println!("\nCannot send yet:");
                    for b in &r.blockers {
                        println!("  {b}");
                    }
                    return;
                }
                match &r.outcome {
                    None | Some(_) if nothing_to_post => println!("\nnothing to post"),
                    None => println!(
                        "\nplan {}: run again with the same options and --yes to send it.",
                        r.plan_id
                    ),
                    Some(o) if verify_only => {
                        if o.mismatches.is_empty() {
                            println!(
                                "\nVerified {} row(s); Canvas matches the local grades.",
                                r.grades.len()
                            );
                        } else {
                            println!(
                                "\nVerified {} row(s); {} mismatch(es):",
                                r.grades.len(),
                                o.mismatches.len()
                            );
                            for m in &o.mismatches {
                                println!("  {m}");
                            }
                        }
                        println!(
                            "{} of {} row(s) already released to students (posted_at set)",
                            o.visible_ids.len(),
                            r.grades.len()
                        );
                    }
                    Some(o) if o.verified => {
                        println!("\nPosted {} grade(s); Canvas verified.", o.posted);
                        println!("skipped {} unchanged", o.unchanged);
                        print_released(r, o);
                    }
                    Some(o) => {
                        println!(
                            "\nPosted {}; skipped {} unchanged; {} row(s) differ on Canvas:",
                            o.posted,
                            o.unchanged,
                            o.mismatches.len()
                        );
                        for m in &o.mismatches {
                            println!("  {m}");
                        }
                        print_released(r, o);
                    }
                }
            })?;
            if let Some(why) = refused_send(&report, student.is_some()) {
                eprintln!("error: {why}");
                return Ok(ExitCode::FAILURE);
            }
            if report
                .outcome
                .as_ref()
                .is_some_and(|o| !o.mismatches.is_empty())
            {
                return Ok(ExitCode::FAILURE);
            }
        }
        Command::Integrity { course, check } => {
            let service = open(&root, Source::Cli)?;
            let report = if check {
                service.check_course_similarity(course)?
            } else {
                service.course_similarity(course)?
            };
            emit(json, &report, |r| {
                println!("{} checked assignment(s)", r.assignments.len());
                for u in &r.unchecked {
                    println!("  not included: {} ({})", u.name, u.reason);
                }
                println!("\nPairs (combined z, p):");
                for p in &r.pairs {
                    let flag = if p.flagged { "FLAG" } else { "    " };
                    let shares: Vec<String> = p
                        .evidence
                        .iter()
                        .map(|e| format!("{:.0}%", e.similarity))
                        .collect();
                    println!(
                        "{flag} z={:5.2} p={:.4}  {} ↔ {}  [{}]",
                        p.combined_z,
                        p.p_value,
                        p.name_a,
                        p.name_b,
                        shares.join(" ")
                    );
                }
                println!("\nStudents (best match per assignment):");
                for st in r.students.iter().take(10) {
                    let flag = if st.flagged { "FLAG" } else { "    " };
                    println!(
                        "{flag} z={:5.2} p={:.4}  {}",
                        st.combined_z, st.p_value, st.name
                    );
                }
            })?;
        }
        Command::Compare {
            target,
            student_a,
            student_b,
        } => {
            let cmp = open(&root, Source::Cli)?.compare_pair(target, student_a, student_b)?;
            emit(json, &cmp, |c| {
                println!("{:.1} % similar: {} ↔ {}", c.score, c.a.name, c.b.name);
                for (start, end) in &c.a.matches {
                    let passage = c.a.markdown[*start..*end].trim();
                    println!(
                        "\n--- shared passage ({} chars) ---\n{passage}",
                        end - start
                    );
                }
            })?;
        }
        Command::Mcp => mcp::serve(open(&root, Source::Mcp)?).await?,
    }
    Ok(ExitCode::SUCCESS)
}

/// The `tata rubric` commands about the rubric on Canvas.
async fn canvas_rubric(
    root: &std::path::Path,
    json: bool,
    action: RubricAction,
) -> Result<ExitCode> {
    match action {
        RubricAction::Canvas { target } => {
            let info = open(root, Source::Cli)?
                .refresh_canvas_rubric(target)
                .await?;
            emit(json, &info, |info| match info {
                None => println!("{target} has no rubric on Canvas."),
                Some(info) => {
                    println!(
                        "{} (Canvas rubric {}, {} pts)",
                        info.title, info.id, info.points
                    );
                    for (name, pts) in &info.criteria {
                        println!("  {name} ({pts} pts)");
                    }
                    if !info.without_notes.is_empty() {
                        println!("without notes: {}", info.without_notes.join(", "));
                    }
                    print_rubric_hint(target, info);
                }
            })?;
        }
        RubricAction::Import {
            target,
            save_as,
            no_fill,
        } => {
            let done = open(root, Source::Cli)?
                .import_canvas_rubric(
                    target,
                    &tata_service::ImportRubricOptions { save_as, no_fill },
                )
                .await?;
            emit(json, &done, print_import)?;
        }
        RubricAction::Link { target } => {
            let info = open(root, Source::Cli)?.link_canvas_rubric(target).await?;
            emit(json, &info, |i| {
                println!(
                    "Linked '{}' to Canvas rubric {}.",
                    i.linked_to.as_deref().unwrap_or_default(),
                    i.id
                );
            })?;
        }
        RubricAction::Sync { target } => {
            let sync = open(root, Source::Cli)?.rubric_sync(target).await?;
            emit(json, &sync, |s| print_sync(target, s))?;
        }
        RubricAction::Pull { target, no_fill } => {
            let done = open(root, Source::Cli)?
                .pull_canvas_rubric(target, no_fill)
                .await?;
            emit(json, &done, print_import)?;
        }
        RubricAction::Push { target, yes } => {
            let done = open(root, Source::Cli)?.push_rubric(target, yes).await?;
            emit(json, &done, |p| {
                if yes {
                    println!(
                        "{} Canvas rubric {}.",
                        if p.created { "Created" } else { "Updated" },
                        p.canvas_rubric
                    );
                } else if p.changes.is_empty() {
                    println!(
                        "Canvas rubric {} already matches (dry run: nothing sent).",
                        p.canvas_rubric
                    );
                } else if p.created {
                    println!(
                        "Would create a Canvas rubric for this assignment (dry run: nothing sent)."
                    );
                } else {
                    println!(
                        "Would update Canvas rubric {} (dry run: nothing sent).",
                        p.canvas_rubric
                    );
                }
                for c in &p.changes {
                    println!("  {}: {}", c.criterion, c.what);
                }
                for note in &p.notes {
                    println!("note: {note}");
                }
            })?;
        }
        RubricAction::Fill { target } => {
            let done = open(root, Source::Cli)?.fill_rubric_notes(target).await?;
            emit(json, &done, print_import)?;
        }
        _ => unreachable!("only Canvas rubric commands come here"),
    }
    Ok(ExitCode::SUCCESS)
}

async fn rubric(root: &std::path::Path, json: bool, action: RubricAction) -> Result<ExitCode> {
    match action {
        RubricAction::Canvas { .. }
        | RubricAction::Import { .. }
        | RubricAction::Link { .. }
        | RubricAction::Sync { .. }
        | RubricAction::Pull { .. }
        | RubricAction::Push { .. }
        | RubricAction::Fill { .. } => return canvas_rubric(root, json, action).await,
        RubricAction::Draft { target, save_as } => {
            let draft = open(root, Source::Cli)?
                .draft_rubric(target, save_as.as_deref())
                .await?;
            emit(json, &draft, |d| {
                for u in &d.unstated {
                    println!("# left to students: {u}");
                }
                print!("{}", d.rubric.toml);
                if let Some(name) = &d.saved_as {
                    eprintln!("saved as library rubric '{name}'");
                }
            })?;
        }
        RubricAction::Show { name } => {
            let view = open(root, Source::Cli)?.rubric(&name)?;
            emit(json, &view, |v| print!("{}", v.toml))?;
        }
        RubricAction::Validate { file } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let problems = Service::validate_rubric(&text);
            let ok = problems.is_empty();
            let report = serde_json::json!({"valid": ok, "problems": problems});
            emit(json, &report, |_| {
                if ok {
                    println!("valid");
                }
                for p in &problems {
                    println!("- {p}");
                }
            })?;
            if !ok {
                return Ok(ExitCode::FAILURE);
            }
        }
        RubricAction::Save { name, file } => {
            let text = std::fs::read_to_string(&file)
                .with_context(|| format!("cannot read {}", file.display()))?;
            let view = open(root, Source::Cli)?.save_rubric(&name, &text)?;
            emit(json, &view, |v| {
                println!("saved rubric '{}' ({} pts)", v.name, v.max_points);
            })?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs stages with live progress: bars on a terminal, plain lines on
/// stderr otherwise, and no progress at all with `--json`.
async fn run(
    service: &Service,
    target: AssignmentKey,
    stages: &[StageName],
    options: RunOptions,
    json: bool,
) -> Result<Vec<tata_service::StageSummary>> {
    let cancel = CancellationToken::new();
    {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                eprintln!("\nStopping after the students in progress…");
                cancel.cancel();
            }
        });
    }
    let names: HashMap<u64, String> = service
        .pipeline()
        .store
        .students(target.course_id)?
        .into_iter()
        .map(|s| (s.id, s.display_name().to_owned()))
        .collect();
    let bars = MultiProgress::new();
    #[expect(
        clippy::literal_string_with_formatting_args,
        reason = "an indicatif template, not a format string"
    )]
    let style = ProgressStyle::with_template("{prefix:>8.bold} [{bar:30}] {pos}/{len} {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
    let current: Arc<Mutex<Option<ProgressBar>>> = Arc::new(Mutex::new(None));
    let sink: Sink = {
        let current = Arc::clone(&current);
        let bars = bars.clone();
        let say = {
            let bars = bars.clone();
            move |line: String| {
                if json {
                } else if bars.is_hidden() {
                    eprintln!("{line}");
                } else {
                    let _ = bars.println(line);
                }
            }
        };
        Arc::new(move |event| {
            let mut bar = current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match event {
                Event::StageStarted { stage, total } => {
                    let b = bars.add(ProgressBar::new(total as u64));
                    if json {
                        b.set_draw_target(indicatif::ProgressDrawTarget::hidden());
                    }
                    b.set_style(style.clone());
                    b.set_prefix(stage.label());
                    *bar = Some(b);
                }
                Event::Item {
                    student_id, status, ..
                } => {
                    if let Some(b) = bar.as_ref() {
                        b.inc(1);
                        let who = names
                            .get(&student_id)
                            .cloned()
                            .unwrap_or_else(|| student_id.to_string());
                        match status {
                            ItemStatus::Failed(message) => say(format!("  ✗ {who}: {message}")),
                            ItemStatus::Done { detail: Some(d) } => {
                                b.set_message(format!("{who}: {d}"));
                            }
                            _ => b.set_message(who),
                        }
                    }
                }
                Event::Notice { message, .. } => say(format!("  • {message}")),
                Event::StageFinished { stage, summary } => {
                    let line = format!(
                        "{} done, {} unchanged, {} skipped, {} failed{}",
                        summary.done,
                        summary.cached,
                        summary.skipped,
                        summary.failed,
                        if summary.cancelled { " (stopped)" } else { "" }
                    );
                    match bar.take() {
                        Some(b) if !bars.is_hidden() && !json => b.finish_with_message(line),
                        _ => say(format!("{:>8}: {line}", stage.label())),
                    }
                }
            }
        })
    };
    Ok(service.run(target, stages, options, &cancel, &sink).await?)
}

#[cfg(test)]
mod tests {
    use tata_service::{AssignmentKey, StageState, SubmissionRow, SubmissionStatusChange};

    use super::{StatusArg, change_text, warnings_note};

    fn row(status: &str, deducted: f64) -> SubmissionRow {
        SubmissionRow {
            student_id: 10,
            name: "Ada Lovelace".into(),
            submitted_at: Some("2026-11-01T00:00:00Z".into()),
            status: status.into(),
            seconds_late: 0,
            points_deducted: deducted,
            content_score: None,
            final_score: None,
            not_fetched: false,
        }
    }

    fn sent(changes: &serde_json::Value) -> tata_service::PublishReport {
        let mut report = serde_json::json!({
            "key": {"course_id": 1, "assignment_id": 2},
            "dry_run": false, "points_possible": 5.0, "no_rubric": true,
            "criteria": [], "grades": [], "skipped": [], "already_graded": 0,
            "mark_missing": [], "late_deductions": [],
            "outcome": tata_service::PublishOutcome::nothing(None),
        });
        for (k, v) in changes.as_object().unwrap() {
            report[k] = v.clone();
        }
        serde_json::from_value(report).unwrap()
    }

    #[test]
    fn a_submission_never_fetched_is_marked() {
        use super::submission_line;
        let fetched = row("none", 0.0);
        let not_fetched = SubmissionRow {
            not_fetched: true,
            ..row("none", 0.0)
        };
        assert!(!submission_line(&fetched).contains("not fetched"));
        assert_eq!(
            submission_line(&not_fetched),
            format!("{}  not fetched", submission_line(&fetched))
        );
    }

    #[test]
    fn a_send_that_held_back_its_students_is_refused() {
        use serde_json::json;

        use super::refused_send;
        let skipped = sent(&json!({"skipped": [["Ada", "submitted but not graded yet"]]}));
        let why = refused_send(&skipped, true).unwrap();
        assert!(why.contains("Ada: submitted but not graded yet"), "{why}");
        assert!(
            refused_send(&skipped, false).is_some(),
            "the whole class too"
        );

        let by_hand = sent(&json!({"hand_graded": [
            {"student_id": 10, "name": "Ada", "canvas": 4.0, "planned": 5.0}
        ]}));
        assert!(
            refused_send(&by_hand, true)
                .unwrap()
                .contains("--overwrite")
        );

        let placeholder = sent(&json!({"placeholders": [
            {"student_id": 10, "name": "Ada", "canvas": 0.0, "planned": 9.5}
        ]}));
        let why = refused_send(&placeholder, true).unwrap();
        assert!(why.contains("--overwrite --student 10"), "{why}");

        let not_due = sent(&json!({"not_marked": [["Alan", "not due yet"]]}));
        assert!(refused_send(&not_due, true).is_some(), "the named student");
        assert!(
            refused_send(&not_due, false).is_none(),
            "a class send leaves students who are not due alone"
        );

        // Nothing held back, something posted, or only a dry run: no refusal.
        assert!(refused_send(&sent(&json!({})), true).is_none());
        let posted = sent(&json!({
            "grades": [{"student_id": 11, "name": "Alan", "score": 5.0, "current": null,
                        "changes": true}],
            "skipped": [["Ada", "submitted but not graded yet"]],
        }));
        assert!(refused_send(&posted, false).is_none());
        let dry = sent(&json!({"dry_run": true, "outcome": null,
                               "skipped": [["Ada", "submitted but not graded yet"]]}));
        assert!(refused_send(&dry, true).is_none());
    }

    fn config(args: &[&str]) -> anyhow::Result<(tata_service::SettingsLevel, Vec<String>)> {
        use clap::Parser as _;
        let cli = super::Cli::try_parse_from(["tata", "config"].iter().chain(args).copied())?;
        let super::Command::Config { action } = cli.command else {
            unreachable!()
        };
        match action {
            super::ConfigAction::Show { target, at } => Ok((at.level(target.as_deref())?, vec![])),
            super::ConfigAction::Set { args, at } | super::ConfigAction::Reset { args, at } => {
                let (target, rest) = super::split_target(&args);
                Ok((at.level(target)?, rest.to_vec()))
            }
        }
    }

    #[test]
    fn config_takes_the_target_like_every_other_command() {
        use tata_service::SettingsLevel::{Assignment, Course, Workspace};
        let a = Assignment {
            course_id: 12345,
            assignment_id: 67890,
        };
        assert_eq!(config(&["show", "12345/67890"]).unwrap().0, a);
        assert_eq!(
            config(&["show", "--assignment", "12345/67890"]).unwrap().0,
            a
        );
        assert_eq!(
            config(&["show", "12345"]).unwrap().0,
            Course { course_id: 12345 }
        );
        assert_eq!(config(&["show"]).unwrap().0, Workspace);
        assert_eq!(
            config(&["set", "12345/67890", "grading.provider", "basalt"]).unwrap(),
            (a, vec!["grading.provider".into(), "basalt".into()])
        );
        assert_eq!(
            config(&["set", "grading.provider", "basalt"]).unwrap(),
            (Workspace, vec!["grading.provider".into(), "basalt".into()])
        );
        assert_eq!(
            config(&["set", "grading.provider", "basalt", "--course", "12345"])
                .unwrap()
                .0,
            Course { course_id: 12345 }
        );
        assert_eq!(
            config(&["reset", "12345/67890", "grading.provider"]).unwrap(),
            (a, vec!["grading.provider".into()])
        );
        let both = config(&["show", "12345/67890", "--course", "12345"]).unwrap_err();
        assert!(both.to_string().contains("once"), "{both}");
        assert!(config(&["show", "lab-3"]).is_err());
    }

    #[test]
    fn set_and_reset_confirm_in_one_line() {
        let view = tata_service::SettingsView {
            level: tata_service::SettingsLevel::Assignment {
                course_id: 12345,
                assignment_id: 67890,
            },
            effective: serde_json::json!({
                "grading": {"provider": "deepseek", "max_parallel": 4},
                "plagiarism": {"display_threshold": 0.8},
            }),
            set_here: vec![],
            issues: vec![],
        };
        assert_eq!(
            super::change_line("grading.provider", Some(true), &view),
            "Removed grading.provider from assignment 12345/67890; now \"deepseek\" (from the \
             level above)."
        );
        assert_eq!(
            super::change_line("plagiarism.display_threshold", Some(false), &view),
            "plagiarism.display_threshold was not set at assignment 12345/67890; it stays 0.8."
        );
        assert!(!super::change_line("grading.provider", Some(true), &view).contains('\n'));
        assert_eq!(
            super::change_line("grading.max_parallel", None, &view),
            "Set grading.max_parallel = 4 at assignment 12345/67890."
        );
        let workspace = tata_service::SettingsView {
            level: tata_service::SettingsLevel::Workspace,
            ..view
        };
        assert!(
            super::change_line("grading.provider", Some(true), &workspace)
                .ends_with("(the default).")
        );
    }

    #[test]
    fn scores_come_in_a_stable_order() {
        let student = |id: u64, name: &str, score: Option<f64>| tata_service::StudentStatus {
            student_id: id,
            name: name.into(),
            submitted: true,
            late: false,
            missing: false,
            converted: StageState::Pending,
            graded: StageState::Pending,
            score,
            max_score: Some(10.0),
            edited: vec![],
            reviewed: false,
        };
        let students = [
            student(30, "grace Hopper", Some(9.0)),
            student(10, "Alan Turing", Some(7.0)),
            student(20, "Ada Lovelace", None),
            student(5, "Alan Turing", Some(8.0)),
        ];
        let ids = |by_uid| -> Vec<u64> {
            super::scored_in_order(&students, by_uid)
                .iter()
                .map(|s| s.student_id)
                .collect()
        };
        assert_eq!(ids(false), [5, 10, 30], "by name, any case; ties by id");
        assert_eq!(
            super::score_line(&students[1]),
            "   7.0 / 10.0          10  Alan Turing"
        );
        assert_eq!(ids(true), [5, 10, 30]);
        let students = [student(30, "Ada", Some(1.0)), student(10, "Bea", Some(1.0))];
        assert_eq!(
            super::scored_in_order(&students, true)
                .iter()
                .map(|s| s.student_id)
                .collect::<Vec<_>>(),
            [10, 30]
        );
    }

    #[test]
    fn run_takes_a_list_of_students_and_unscored() {
        use clap::Parser as _;
        let cli = super::Cli::try_parse_from([
            "tata",
            "run",
            "1/2",
            "-s",
            "grade",
            "--student",
            "10,11",
            "--unscored",
        ])
        .unwrap();
        let super::Command::Run {
            student, unscored, ..
        } = cli.command
        else {
            unreachable!()
        };
        assert_eq!((student, unscored), (vec![10, 11], true));
        assert!(
            super::Cli::try_parse_from(["tata", "run", "1/2", "--unscored", "--force"]).is_err(),
            "--force regrades everyone; --unscored only the ungraded"
        );
    }

    #[test]
    fn import_takes_pairs_or_a_course_with_a_filter() {
        use super::{FilterArgs, ImportRequest, import_matches, import_request};
        let key = |a| AssignmentKey {
            course_id: 12345,
            assignment_id: a,
        };
        let none = FilterArgs::default();
        let search = FilterArgs {
            search: Some("lab".into()),
            ..FilterArgs::default()
        };
        let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            import_request(&strings(&["12345/1", "12345/2"]), &none).unwrap(),
            ImportRequest::Keys(vec![key(1), key(2)])
        );
        assert_eq!(
            import_request(&strings(&["12345"]), &search).unwrap(),
            ImportRequest::Find(12345)
        );
        assert!(
            import_request(&strings(&["12345"]), &none).is_err(),
            "a filter is needed"
        );
        assert!(import_request(&strings(&["12345/1"]), &search).is_err());
        assert!(import_request(&strings(&["12345", "12345/1"]), &none).is_err());

        let found = |ids: &[u64]| -> Vec<tata_service::CanvasAssignment> {
            ids.iter()
                .map(|id| tata_service::CanvasAssignment {
                    id: *id,
                    name: format!("Lab {id}"),
                    due_at: None,
                    points_possible: None,
                    imported: false,
                    source: tata_service::WorkSource::Assignment,
                })
                .collect()
        };
        assert_eq!(
            import_matches(12345, &found(&[7]), false).unwrap(),
            [key(7)]
        );
        let err = import_matches(12345, &found(&[7, 8]), false).unwrap_err();
        assert!(err.to_string().contains("--yes"), "{err}");
        assert_eq!(
            import_matches(12345, &found(&[7, 8]), true).unwrap(),
            [key(7), key(8)]
        );
        assert!(import_matches(12345, &[], true).is_err());
    }

    #[test]
    fn a_missing_review_names_the_dry_run_to_make() {
        use tata_service::PublishOptions;
        assert_eq!(super::publish_flags(&PublishOptions::default()), "");
        let options = PublishOptions {
            student: Some(10),
            overwrite: true,
            no_rubric: true,
            confirm: true,
            ..PublishOptions::default()
        };
        assert_eq!(
            super::publish_flags(&options),
            " --student 10 --no-rubric --overwrite",
            "--yes is not part of the dry run"
        );
    }

    #[test]
    fn a_change_line_shows_the_late_deduction() {
        let change = SubmissionStatusChange {
            key: AssignmentKey {
                course_id: 1,
                assignment_id: 2,
            },
            student_id: 10,
            before: row("none", 0.0),
            after: row("late", 1.0),
        };
        let text = change_text(&change);
        assert!(text.contains("status none → late"), "{text}");
        assert!(text.contains("deduct 0.0 → 1.0"), "{text}");
    }

    #[test]
    fn status_surfaces_stage_warnings() {
        assert_eq!(warnings_note(&StageState::Pending), None);
        assert_eq!(warnings_note(&StageState::Done { warnings: vec![] }), None);
        assert_eq!(
            warnings_note(&StageState::Failed { error: "x".into() }),
            None
        );
        assert_eq!(
            warnings_note(&StageState::Done {
                warnings: vec!["a: no pages".into(), "b: slow".into()],
            }),
            Some("2 warning(s): a: no pages; b: slow".into())
        );
        let many: Vec<String> = (1..=5).map(|n| format!("w{n}")).collect();
        assert_eq!(
            warnings_note(&StageState::Done { warnings: many }),
            Some("5 warning(s): w1; w2; w3 (+2 more)".into())
        );
    }

    fn rows(path: &std::path::Path) -> Vec<(u64, String, Option<f64>)> {
        super::read_late_csv(path)
            .unwrap()
            .into_iter()
            .map(|r| (r.student_id, r.status, r.days))
            .collect()
    }

    #[test]
    fn a_late_csv_takes_a_header_and_skips_blanks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.csv");
        std::fs::write(
            &path,
            "uid,status,days\n10,late,2\n11,EXCUSED,\n\n# a note\n12,missing\n",
        )
        .unwrap();
        assert_eq!(
            rows(&path),
            [
                (10, "late".to_owned(), Some(2.0)),
                (11, "excused".to_owned(), None),
                (12, "missing".to_owned(), None),
            ],
            "days reach the writer as days"
        );
    }

    #[test]
    fn a_late_csv_rejects_unknown_statuses_and_days_outside_late() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.csv");
        std::fs::write(&path, "10,missing,1\n").unwrap();
        let err = super::read_late_csv(&path).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("day") && err.contains("line 1"), "{err}");
        std::fs::write(&path, "10,absent,\n").unwrap();
        assert!(super::read_late_csv(&path).is_err());
    }

    #[test]
    fn a_late_csv_rejects_a_mistyped_first_uid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.csv");
        std::fs::write(&path, "1O,late,1\n10,missing\n").unwrap();
        let err = format!("{:#}", super::read_late_csv(&path).unwrap_err());
        assert!(err.contains("line 1") && err.contains("1O"), "{err}");

        // A real header word is accepted in any case.
        std::fs::write(&path, "Student,status,days\n10,late,1\n").unwrap();
        assert_eq!(super::read_late_csv(&path).unwrap().len(), 1);
    }

    #[test]
    fn a_canvas_export_header_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.csv");
        std::fs::write(&path, "user_id,status,days\n10,late,2\n11,missing,\n").unwrap();
        assert_eq!(
            rows(&path),
            [
                (10, "late".to_owned(), Some(2.0)),
                (11, "missing".to_owned(), None),
            ],
            "Canvas's own export header is not a student id"
        );
    }

    #[test]
    fn late_days_must_be_finite_and_fit() {
        for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 1e300, -1.0] {
            let err = super::check_days(StatusArg::Late, Some(bad)).unwrap_err();
            assert!(err.to_string().starts_with("--days"), "{bad}: {err}");
        }
        assert_eq!(super::days_to_seconds(1.0), Some(86_400));
        assert_eq!(
            super::days_to_seconds(0.0),
            Some(0),
            "0 days is a valid (no-op) late window"
        );
    }

    #[test]
    fn a_late_csv_with_a_bad_days_in_its_last_row_is_rejected_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.csv");
        std::fs::write(&path, "10,late,1\n11,late,inf\n").unwrap();
        let err = super::read_late_csv(&path).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("line 2"), "{err}");
    }
}
