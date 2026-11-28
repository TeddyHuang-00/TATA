//! `tata` — the command-line face of the grading pipeline.
//!
//! Everything the desktop app does is available here for scripting. Secrets
//! come from the environment (or a `.env` file in the workspace):
//! `CANVAS_ACCESS_TOKEN`, and provider keys via `${VAR}` placeholders or
//! `TATA_<PROVIDER>_API_KEY`.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use tata_core::{
    edit::TomlFile,
    store::Source,
    workspace::{Assignment, Workspace},
};
use tata_pipeline::{EnvSecrets, Event, ItemStatus, Pipeline, Sink, Stage};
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
    #[command(subcommand)]
    command: Command,
}

#[allow(clippy::doc_markdown, rustdoc::bare_urls)]
#[derive(Subcommand)]
enum Command {
    /// Create a workspace with starter prompts, an example rubric, and a local Ollama provider.
    Init {
        /// Canvas address, e.g. https://school.instructure.com
        #[arg(long)]
        canvas: Option<String>,
    },
    /// List the Canvas courses you teach (with --all, every active course).
    Courses {
        #[arg(long)]
        all: bool,
    },
    /// List a course's Canvas assignments.
    Assignments { course: u64 },
    /// Add a Canvas course and some of its assignments to the workspace.
    Import {
        course: u64,
        /// Assignment ids to import (none: only the course).
        assignments: Vec<u64>,
    },
    /// Run pipeline stages for an assignment (default: all of them).
    Run {
        /// <course id>/<assignment id>, e.g. 271218/3049812
        target: String,
        #[arg(long, short, value_delimiter = ',')]
        stages: Vec<StageArg>,
    },
    /// Show each student's latest score for an assignment.
    Scores { target: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum StageArg {
    Fetch,
    Convert,
    Grade,
    Score,
}

impl From<StageArg> for Stage {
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

fn open(root: &std::path::Path) -> Result<Pipeline> {
    let _ = dotenvy::from_path(root.join(".env"));
    let ws = Workspace::open(root).with_context(|| {
        format!(
            "run `tata init` first (or pass --workspace); looked in {}",
            root.display()
        )
    })?;
    Ok(Pipeline::open(ws, Arc::new(EnvSecrets), Source::Cli)?)
}

fn canvas_client(ws: &Workspace) -> Result<tata_canvas::CanvasClient> {
    let base = ws
        .canvas()?
        .base_url
        .context("set [canvas] base_url in tata.toml (or `tata init --canvas <url>`)")?;
    let token = std::env::var("CANVAS_ACCESS_TOKEN")
        .context("set CANVAS_ACCESS_TOKEN (environment or the workspace .env file)")?;
    Ok(tata_canvas::CanvasClient::new(&base, &token)?)
}

fn find_assignment(ws: &Workspace, target: &str) -> Result<Assignment> {
    let (course, assignment) = target
        .split_once('/')
        .context("expected <course id>/<assignment id>, e.g. 271218/3049812")?;
    let course = ws.course(
        course
            .trim()
            .parse()
            .context("course id must be a number")?,
    )?;
    let id: u64 = assignment
        .trim()
        .parse()
        .context("assignment id must be a number")?;
    ws.assignments(&course)?
        .into_iter()
        .find(|a| a.id == id)
        .with_context(|| {
            format!(
                "assignment {id} is not imported; run `tata import {} {id}`",
                course.id
            )
        })
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let root = workspace_root(cli.workspace);

    match cli.command {
        Command::Init { canvas } => {
            let ws = Workspace::init(&root)?;
            if let Some(url) = canvas {
                let mut file = TomlFile::open(root.join("tata.toml"))?;
                file.set("canvas", "base_url", url.trim())?;
                file.save()?;
            }
            println!("Workspace ready at {}", ws.root().display());
        }
        Command::Courses { all } => {
            let pipeline = open(&root)?;
            let client = canvas_client(&pipeline.workspace)?;
            for course in client.courses().await? {
                if all || course.is_teaching() {
                    println!("{:>8}  {}", course.id, course.name);
                }
            }
        }
        Command::Assignments { course } => {
            let pipeline = open(&root)?;
            let client = canvas_client(&pipeline.workspace)?;
            for a in client.assignments(course).await? {
                let due = a.due_at.as_deref().unwrap_or("no due date");
                println!("{:>8}  {}  ({due})", a.id, a.name);
            }
        }
        Command::Import {
            course,
            assignments,
        } => {
            let pipeline = open(&root)?;
            let client = canvas_client(&pipeline.workspace)?;
            let canvas_course = client
                .courses()
                .await?
                .into_iter()
                .find(|c| c.id == course)
                .with_context(|| format!("course {course} is not among your active courses"))?;
            let ws = &pipeline.workspace;
            let local = ws.add_course(course, &canvas_course.name)?;
            println!("Course {} — {}", local.id, local.name);
            for id in assignments {
                let a = client.assignment(course, id).await?;
                ws.add_assignment(&local, id, &a.name)?;
                println!("  + {id} — {}", a.name);
            }
        }
        Command::Run { target, stages } => {
            let pipeline = open(&root)?;
            let assignment = find_assignment(&pipeline.workspace, &target)?;
            let stages: Vec<Stage> = if stages.is_empty() {
                Stage::ALL.to_vec()
            } else {
                stages.into_iter().map(Into::into).collect()
            };
            run(&pipeline, &assignment, &stages).await?;
        }
        Command::Scores { target } => {
            let pipeline = open(&root)?;
            let assignment = find_assignment(&pipeline.workspace, &target)?;
            scores(&pipeline, &assignment)?;
        }
    }
    Ok(())
}

async fn run(pipeline: &Pipeline, assignment: &Assignment, stages: &[Stage]) -> Result<()> {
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
    let names: HashMap<u64, String> = pipeline
        .store
        .students(assignment.course_id)?
        .into_iter()
        .map(|s| (s.id, s.display_name().to_owned()))
        .collect();
    let bars = MultiProgress::new();
    let style = ProgressStyle::with_template("{prefix:>8.bold} [{bar:30}] {pos}/{len} {msg}")
        .expect("valid template")
        .progress_chars("=> ");
    let current: Arc<Mutex<Option<ProgressBar>>> = Arc::new(Mutex::new(None));
    let sink: Sink = {
        let current = Arc::clone(&current);
        let bars = bars.clone();
        // Without a terminal the bars are hidden; print plain lines instead.
        let say = {
            let bars = bars.clone();
            move |line: String| {
                if bars.is_hidden() {
                    eprintln!("{line}");
                } else {
                    let _ = bars.println(line);
                }
            }
        };
        Arc::new(move |event| {
            let mut bar = current.lock().expect("progress lock");
            match event {
                Event::StageStarted { stage, total } => {
                    let b = bars.add(ProgressBar::new(total as u64));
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
                Event::Notice { message, .. } => {
                    say(format!("  • {message}"));
                }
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
                        Some(b) if !bars.is_hidden() => b.finish_with_message(line),
                        _ => say(format!("{:>8}: {line}", stage.label())),
                    }
                }
            }
        })
    };
    let results = pipeline
        .run_stages(stages, assignment, &cancel, &sink)
        .await?;
    if results.iter().any(|(_, s)| s.failed > 0) {
        bail!("some students failed; rerun to retry only those");
    }
    Ok(())
}

fn scores(pipeline: &Pipeline, assignment: &Assignment) -> Result<()> {
    let settings = pipeline.workspace.settings(assignment)?;
    let rubric = pipeline.workspace.rubric(
        settings
            .grading
            .rubric
            .as_deref()
            .context("no rubric chosen")?,
    )?;
    let students = pipeline.store.students(assignment.course_id)?;
    let grades = tata_pipeline::load_grades(pipeline, assignment.id)?;
    for student in &students {
        let Some((_, record)) = grades.iter().find(|(id, _)| *id == student.id) else {
            continue;
        };
        match tata_pipeline::score_student(
            &pipeline.store,
            &rubric,
            assignment.id,
            student.id,
            &record.response,
        )? {
            Ok(s) => println!(
                "{:>6.1} / {:<6.1} {}{}",
                s.report.total,
                s.report.max,
                student.display_name(),
                if s.overridden.is_empty() {
                    ""
                } else {
                    "  (edited)"
                }
            ),
            Err(e) => println!("{:>15} {}: {e}", "—", student.display_name()),
        }
    }
    Ok(())
}
