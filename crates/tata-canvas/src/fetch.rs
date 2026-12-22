//! Downloading an assignment's submissions into the workspace.
//!
//! Every student who handed something in gets `raw/<student id>/` holding
//! their files under the original names: attachments as uploaded, a text
//! entry as `submission.html`, a website entry as `submission-url.txt`.
//! The assignment instructions are saved as `description.html` next to `raw/`.
//!
//! A student is re-downloaded only when Canvas reports different content
//! (attachment ids, timestamps, sizes, or body text), tracked through the
//! store's fetch-stage input hash. Folders of students who no longer have a
//! submission are removed.

use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};

use futures::StreamExt;
use tata_core::{
    discussion,
    hash::InputHash,
    store::{self, Stage, Store},
    workspace::{Assignment, Source as WorkSource},
};
use tokio_util::sync::CancellationToken;

use crate::{
    CanvasClient, CanvasError,
    models::{Attachment, Submission},
};

/// Body of a text-entry submission.
pub const BODY_FILE: &str = "submission.html";
/// URL of a website submission.
pub const URL_FILE: &str = "submission-url.txt";
/// Assignment instructions, next to `raw/`.
pub const DESCRIPTION_FILE: &str = "description.html";

/// Progress reported while fetching.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FetchEvent {
    /// Canvas listed this many submission records.
    Listed { total: usize },
    /// One student is done.
    Student {
        student_id: u64,
        name: String,
        outcome: StudentOutcome,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StudentOutcome {
    /// New or changed files were downloaded.
    Downloaded {
        files: usize,
    },
    /// Nothing changed since the last fetch.
    Unchanged,
    /// The student has not submitted anything.
    NoSubmission,
    Failed(String),
}

/// Totals for one fetch.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FetchSummary {
    pub downloaded: usize,
    pub unchanged: usize,
    pub no_submission: usize,
    pub failed: usize,
    /// Student folders removed because the submission disappeared.
    pub removed: usize,
    /// True when Canvas listed nothing and existing files were kept.
    pub kept_existing: bool,
    /// A quiz: who took it was read, and its answers come from its report.
    pub quiz: bool,
    /// A classic quiz whose answers were read from Canvas: how many students'.
    pub quiz_answers: Option<usize>,
    pub cancelled: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error(transparent)]
    Canvas(#[from] CanvasError),
    #[error(transparent)]
    Store(#[from] store::StoreError),
    #[error("cannot update {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> FetchError + '_ {
    move |source| FetchError::Io {
        path: path.to_owned(),
        source,
    }
}

/// What one student's folder should contain.
///
/// Owns its data so the per-student download futures are `Send` without
/// higher-ranked lifetimes (needed to spawn the pipeline on a runtime).
struct Plan {
    student_id: u64,
    name: String,
    files: Vec<(String, Source)>,
    hash: String,
}

enum Source {
    Text(String),
    Download(Attachment),
}

impl Plan {
    fn new(submission: &Submission) -> Self {
        let mut files = Vec::new();
        let mut taken = HashSet::new();
        let mut hash = InputHash::new();
        if let Some(body) = submission.body.as_deref().filter(|b| !b.trim().is_empty()) {
            taken.insert(BODY_FILE.to_owned());
            files.push((BODY_FILE.to_owned(), Source::Text(body.to_owned())));
            hash = hash.text("body").text(body);
        }
        if let Some(url) = submission.url.as_deref().filter(|u| !u.trim().is_empty()) {
            taken.insert(URL_FILE.to_owned());
            files.push((URL_FILE.to_owned(), Source::Text(url.to_owned())));
            hash = hash.text("url").text(url);
        }
        for attachment in &submission.attachments {
            let name = unique_name(&sanitize_file_name(attachment.name()), &mut taken);
            hash = hash
                .text("attachment")
                .text(&attachment.id.to_string())
                .text(&name)
                .text(attachment.updated_at.as_deref().unwrap_or_default())
                .text(&attachment.size.to_string());
            files.push((name, Source::Download(attachment.clone())));
        }
        let user = submission.user.as_ref();
        let name = user
            .map(|u| u.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Student {}", submission.user_id));
        Self {
            student_id: submission.user_id,
            name,
            files,
            hash: hash.finish(),
        }
    }
}

impl Plan {
    /// A student's part of a discussion: `discussion.json` and the files
    /// attached to their entries. Nothing when they have not posted.
    fn discussion(submission: &Submission, thread: &crate::discussion::Thread) -> Self {
        let student_id = submission.user_id;
        let name = submission
            .user
            .as_ref()
            .map(|u| u.name.clone())
            .filter(|n| !n.is_empty())
            .or_else(|| thread.name_of(student_id))
            .unwrap_or_else(|| format!("Student {student_id}"));
        let mut taken = HashSet::from([discussion::FILE.to_owned()]);
        let mut files = Vec::new();
        let mut hash = InputHash::new().text("discussion");
        let (mut posts, attachments) = thread.posts_of(student_id, &name);
        posts.due_at.clone_from(&submission.cached_due_date);
        for (entry, attachment) in attachments {
            let file = unique_name(&sanitize_file_name(attachment.name()), &mut taken);
            hash = hash
                .text("attachment")
                .text(&attachment.id.to_string())
                .text(&file)
                .text(attachment.updated_at.as_deref().unwrap_or_default())
                .text(&attachment.size.to_string());
            if let Some(e) = posts.entries.iter_mut().find(|e| e.id == entry) {
                e.attachments.push(file.clone());
            }
            files.push((file, Source::Download(attachment)));
        }
        if posts.entries.is_empty() {
            files.clear();
        } else {
            let json = serde_json::to_string_pretty(&posts).unwrap_or_default();
            hash = hash.text(&json);
            files.insert(0, (discussion::FILE.to_owned(), Source::Text(json)));
        }
        Self {
            student_id,
            name,
            files,
            hash: hash.finish(),
        }
    }
}

/// Reads a discussion: who wrote what, and the whole thread. Its
/// submissions are the assignment's, or for a topic with no Canvas
/// assignment, the course's students (a first post is a submission).
async fn discussion_plans(
    client: &CanvasClient,
    assignment: &Assignment,
    topic_id: u64,
    description: Option<&str>,
) -> Result<(Vec<Submission>, Vec<Plan>), FetchError> {
    let thread = crate::discussion::Thread::read(client, assignment.course_id, topic_id).await?;
    let submissions = if assignment.standalone {
        thread.submissions(&client.students(assignment.course_id).await?)
    } else {
        client
            .submissions(assignment.course_id, assignment.id)
            .await?
    };
    let instructions = thread.instructions(description);
    save_description(&assignment.dir, Some(&instructions)).await?;
    save_thread(&assignment.dir, &thread).await?;
    let plans = submissions
        .iter()
        .map(|s| Plan::discussion(s, &thread))
        .collect();
    Ok((submissions, plans))
}

/// A quiz's answers come from its exported report (`tata quiz import`):
/// fetching reads who took it and when, and leaves the answers alone.
async fn quiz_roster(
    client: &CanvasClient,
    store: &Store,
    assignment: &Assignment,
    quiz_id: Option<u64>,
    description: Option<&str>,
    on_event: &(impl Fn(FetchEvent) + Sync),
) -> Result<FetchSummary, FetchError> {
    save_description(&assignment.dir, description).await?;
    let submissions = client
        .submissions(assignment.course_id, assignment.id)
        .await?;
    on_event(FetchEvent::Listed {
        total: submissions.len(),
    });
    record_metadata(store, assignment, &submissions)?;
    // A classic quiz's answers are on Canvas; a New Quiz's only in its export.
    let quiz_answers = match quiz_id {
        Some(quiz_id) => {
            let report = crate::quiz_api::read(
                client,
                assignment.course_id,
                assignment.id,
                quiz_id,
                &assignment.name,
            )
            .await?;
            save_quiz(assignment, &report).await?;
            for student in &report.students {
                on_event(FetchEvent::Student {
                    student_id: student.student_id,
                    name: student.name.clone(),
                    outcome: StudentOutcome::Downloaded {
                        files: student.answers.answers.len(),
                    },
                });
            }
            Some(report.students.len())
        }
        None => None,
    };
    Ok(FetchSummary {
        downloaded: quiz_answers.unwrap_or(0),
        quiz: true,
        quiz_answers,
        ..FetchSummary::default()
    })
}

/// Saves a quiz's questions and each student's answers, replacing every
/// student's earlier ones. Nothing is written when no one took it.
pub async fn save_quiz(
    assignment: &Assignment,
    report: &crate::quiz_report::Report,
) -> Result<(), FetchError> {
    use tata_core::quiz;
    if report.students.is_empty() {
        return Ok(());
    }
    write_text(
        &assignment.dir.join(quiz::QUESTIONS_FILE),
        &pretty(&report.questions),
    )
    .await?;
    let raw = assignment.raw_dir();
    let keep: std::collections::HashSet<String> = report
        .students
        .iter()
        .map(|s| s.student_id.to_string())
        .collect();
    if let Ok(mut dirs) = tokio::fs::read_dir(&raw).await {
        while let Ok(Some(entry)) = dirs.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.parse::<u64>().is_ok() && !keep.contains(&name) {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
    for student in &report.students {
        let path = raw.join(student.student_id.to_string()).join(quiz::FILE);
        write_text(&path, &pretty(&student.answers)).await?;
    }
    Ok(())
}

/// Pretty JSON with a final newline.
fn pretty(value: &impl serde::Serialize) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default() + "\n"
}

async fn write_text(path: &Path, text: &str) -> Result<(), FetchError> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|source| FetchError::Io {
                path: dir.to_owned(),
                source,
            })?;
    }
    tokio::fs::write(path, text)
        .await
        .map_err(|source| FetchError::Io {
            path: path.to_owned(),
            source,
        })
}

/// Fetches every submission of `assignment` into its `raw/` folder.
///
/// `on_event` is called from the fetching task as each student finishes.
/// When `cancel` fires, students not yet started are skipped; downloads in
/// flight finish.
pub async fn fetch_assignment(
    client: &CanvasClient,
    store: &Store,
    assignment: &Assignment,
    concurrency: usize,
    cancel: &CancellationToken,
    on_event: impl Fn(FetchEvent) + Sync,
) -> Result<FetchSummary, FetchError> {
    // A topic with no Canvas assignment has no assignment to read: its
    // students are the course's, and a first post is a submission.
    let details = if assignment.standalone {
        None
    } else {
        let details = client
            .assignment(assignment.course_id, assignment.id)
            .await?;
        save_attached_rubric(
            &assignment.dir,
            crate::rubric::CanvasRubric::attached(&details).as_ref(),
        )
        .await?;
        Some(details)
    };
    let description = details.as_ref().and_then(|d| d.description.as_deref());

    let (submissions, plans): (Vec<Submission>, Vec<Plan>) = match assignment.source {
        WorkSource::Discussion { topic_id } => {
            discussion_plans(client, assignment, topic_id, description).await?
        }
        WorkSource::Quiz { quiz_id } => {
            return quiz_roster(client, store, assignment, quiz_id, description, &on_event).await;
        }
        WorkSource::Submission => {
            save_description(&assignment.dir, description).await?;
            let submissions = client
                .submissions(assignment.course_id, assignment.id)
                .await?;
            let plans = submissions.iter().map(Plan::new).collect();
            (submissions, plans)
        }
    };
    on_event(FetchEvent::Listed {
        total: submissions.len(),
    });
    record_metadata(store, assignment, &submissions)?;

    let raw = assignment.raw_dir();
    tokio::fs::create_dir_all(&raw)
        .await
        .map_err(io_err(&raw))?;
    let mut summary = FetchSummary::default();

    if submissions.is_empty() {
        // An empty listing may be a permission hiccup rather than a truly
        // empty assignment: never wipe local work on it.
        summary.kept_existing = !student_dirs(&raw).await?.is_empty();
        return Ok(summary);
    }

    // Students whose folders must survive the prune below.
    let keep: HashSet<u64> = plans
        .iter()
        .filter(|p| !p.files.is_empty())
        .map(|p| p.student_id)
        .collect();
    let on_event = &on_event;
    // Plans move into their tasks by value: mapping over `&Plan` makes the
    // future's lifetimes higher-ranked, which stops it from being `Send`.
    let outcomes: Vec<(u64, StudentOutcome)> = futures::stream::iter(plans)
        .map(move |plan| async move {
            let outcome = if cancel.is_cancelled() {
                None
            } else {
                Some(fetch_student(client, store, assignment, &plan).await)
            };
            if let Some(outcome) = &outcome {
                on_event(FetchEvent::Student {
                    student_id: plan.student_id,
                    name: plan.name.clone(),
                    outcome: outcome.clone(),
                });
            }
            outcome.map(|o| (plan.student_id, o))
        })
        .buffer_unordered(concurrency.max(1))
        .filter_map(|o| async move { o })
        .collect()
        .await;

    summary.cancelled = cancel.is_cancelled();
    for (_, outcome) in &outcomes {
        match outcome {
            StudentOutcome::Downloaded { .. } => summary.downloaded += 1,
            StudentOutcome::Unchanged => summary.unchanged += 1,
            StudentOutcome::NoSubmission => summary.no_submission += 1,
            StudentOutcome::Failed(_) => summary.failed += 1,
        }
    }

    if !summary.cancelled {
        // Remove folders of students with no current submission.
        for (student_id, dir) in student_dirs(&raw).await? {
            if !keep.contains(&student_id) {
                tokio::fs::remove_dir_all(&dir)
                    .await
                    .map_err(io_err(&dir))?;
                store.invalidate(assignment.id, Stage::Fetch, Some(student_id))?;
                summary.removed += 1;
            }
        }
    }
    Ok(summary)
}

async fn fetch_student(
    client: &CanvasClient,
    store: &Store,
    assignment: &Assignment,
    plan: &Plan,
) -> StudentOutcome {
    if plan.files.is_empty() {
        return StudentOutcome::NoSubmission;
    }
    let student_id = plan.student_id;
    let dir = assignment.raw_dir().join(student_id.to_string());
    match download_plan(client, store, assignment, plan, &dir).await {
        Ok(outcome) => outcome,
        Err(err) => {
            let message = err.to_string();
            let _ = store.record_error(
                assignment.id,
                student_id,
                Stage::Fetch,
                &plan.hash,
                &message,
            );
            StudentOutcome::Failed(message)
        }
    }
}

async fn download_plan(
    client: &CanvasClient,
    store: &Store,
    assignment: &Assignment,
    plan: &Plan,
    dir: &Path,
) -> Result<StudentOutcome, FetchError> {
    let student_id = plan.student_id;
    let names: BTreeSet<String> = plan.files.iter().map(|(n, _)| n.clone()).collect();
    let cached: Option<Vec<String>> =
        store.cached(assignment.id, student_id, Stage::Fetch, &plan.hash)?;
    if let Some(cached) = cached
        && cached.iter().all(|n| dir.join(n).is_file())
    {
        return Ok(StudentOutcome::Unchanged);
    }

    tokio::fs::create_dir_all(dir).await.map_err(io_err(dir))?;
    for (name, source) in &plan.files {
        let dest = dir.join(name);
        match source {
            Source::Text(text) => tokio::fs::write(&dest, text).await.map_err(io_err(&dest))?,
            Source::Download(attachment) => {
                client.download(&attachment.url, &dest).await?;
            }
        }
    }
    // Drop files that are no longer part of the submission.
    let mut entries = tokio::fs::read_dir(dir).await.map_err(io_err(dir))?;
    while let Some(entry) = entries.next_entry().await.map_err(io_err(dir))? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !names.contains(&name) {
            let path = entry.path();
            if path.is_dir() {
                tokio::fs::remove_dir_all(&path).await
            } else {
                tokio::fs::remove_file(&path).await
            }
            .map_err(io_err(&path))?;
        }
    }
    let list: Vec<&String> = names.iter().collect();
    store.record_ok(assignment.id, student_id, Stage::Fetch, &plan.hash, &list)?;
    Ok(StudentOutcome::Downloaded {
        files: plan.files.len(),
    })
}

pub fn record_metadata(
    store: &Store,
    assignment: &Assignment,
    submissions: &[Submission],
) -> Result<(), store::StoreError> {
    if submissions.is_empty() {
        // An empty listing may be a permission hiccup: never wipe cached rows.
        return Ok(());
    }
    let students: Vec<store::Student> = submissions
        .iter()
        .filter_map(|s| s.user.as_ref())
        .map(|u| store::Student {
            id: u.id,
            name: u.name.clone(),
            sortable_name: if u.sortable_name.is_empty() {
                u.name.clone()
            } else {
                u.sortable_name.clone()
            },
            alias: None,
        })
        .collect();
    store.upsert_students(assignment.course_id, &students)?;
    let rows: Vec<store::Submission> = submissions
        .iter()
        .map(|s| store::Submission {
            student_id: s.user_id,
            submitted_at: s.submitted_at.clone(),
            late: s.late,
            missing: s.missing,
            workflow_state: s.workflow_state.clone(),
            attempt: s.attempt,
            late_policy_status: s.late_policy_status.clone(),
            excused: s.excused.unwrap_or(false),
            seconds_late: s.seconds_late.unwrap_or(0),
            points_deducted: s.points_deducted.unwrap_or(0.0),
        })
        .collect();
    store.upsert_submissions(assignment.id, &rows)?;
    Ok(())
}

/// The whole thread as `thread.json` next to `raw/`, for reading posts in
/// their context.
async fn save_thread(dir: &Path, thread: &crate::discussion::Thread) -> Result<(), FetchError> {
    let path = dir.join(discussion::THREAD_FILE);
    let text = serde_json::to_string_pretty(&thread.to_saved()).map_err(|e| FetchError::Io {
        path: path.clone(),
        source: std::io::Error::other(e),
    })?;
    tokio::fs::create_dir_all(dir).await.map_err(io_err(dir))?;
    tokio::fs::write(&path, text + "\n")
        .await
        .map_err(io_err(&path))
}

async fn save_description(dir: &Path, description: Option<&str>) -> Result<(), FetchError> {
    let path = dir.join(DESCRIPTION_FILE);
    match description.filter(|d| !d.trim().is_empty()) {
        Some(html) => {
            tokio::fs::create_dir_all(dir).await.map_err(io_err(dir))?;
            tokio::fs::write(&path, html).await.map_err(io_err(&path))
        }
        None => Ok(()),
    }
}

/// Keeps `canvas/attached-rubric.json` in step with Canvas, so the rubric
/// there can be offered without reading Canvas again.
pub async fn save_attached_rubric(
    dir: &Path,
    rubric: Option<&crate::rubric::CanvasRubric>,
) -> Result<(), FetchError> {
    let folder = dir.join("canvas");
    let path = folder.join(crate::rubric::ATTACHED_FILE);
    match rubric {
        Some(rubric) => {
            let text = serde_json::to_string_pretty(rubric).map_err(|e| FetchError::Io {
                path: path.clone(),
                source: std::io::Error::other(e),
            })?;
            tokio::fs::create_dir_all(&folder)
                .await
                .map_err(io_err(&folder))?;
            tokio::fs::write(&path, text + "\n")
                .await
                .map_err(io_err(&path))
        }
        None => match tokio::fs::remove_file(&path).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_err(&path)(e)),
            _ => Ok(()),
        },
    }
}

/// `(student id, folder)` for each numeric folder under `raw/`.
async fn student_dirs(raw: &Path) -> Result<Vec<(u64, PathBuf)>, FetchError> {
    let mut out = Vec::new();
    let mut entries = match tokio::fs::read_dir(raw).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(io_err(raw)(e)),
    };
    while let Some(entry) = entries.next_entry().await.map_err(io_err(raw))? {
        let path = entry.path();
        if path.is_dir()
            && let Some(id) = entry.file_name().to_str().and_then(|n| n.parse().ok())
        {
            out.push((id, path));
        }
    }
    Ok(out)
}

/// Makes an uploaded file name safe on every OS.
pub fn sanitize_file_name(name: &str) -> String {
    const RESERVED: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || RESERVED.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "file".to_owned()
    } else {
        cleaned.to_owned()
    }
}

/// `name`, or `stem (2).ext`, `stem (3).ext`, … if already taken.
fn unique_name(name: &str, taken: &mut HashSet<String>) -> String {
    if taken.insert(name.to_owned()) {
        return name.to_owned();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    let mut n = 2u32;
    loop {
        let candidate = format!("{stem} ({n}){ext}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use pretty_assertions::assert_eq;
    use serde_json::json;
    use tata_core::workspace::Workspace;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };

    use super::*;

    #[test]
    fn file_names_are_sanitized_and_deduplicated() {
        assert_eq!(sanitize_file_name("../a:b?.py"), "_a_b_.py");
        assert_eq!(sanitize_file_name("  ...  "), "file");
        let mut taken = HashSet::new();
        assert_eq!(unique_name("lab.ipynb", &mut taken), "lab.ipynb");
        assert_eq!(unique_name("lab.ipynb", &mut taken), "lab (2).ipynb");
        assert_eq!(unique_name("lab.ipynb", &mut taken), "lab (3).ipynb");
        assert_eq!(unique_name("README", &mut taken), "README");
        assert_eq!(unique_name("README", &mut taken), "README (2)");
    }

    struct Fixture {
        server: MockServer,
        dir: tempfile::TempDir,
        store: Store,
        assignment: Assignment,
        client: CanvasClient,
    }

    async fn fixture() -> Fixture {
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::init(dir.path()).unwrap();
        let course = ws.add_course(1, "Course").unwrap();
        let assignment = ws.add_assignment(&course, 2, "Lab").unwrap();
        let client = CanvasClient::new(&server.uri(), "t").unwrap();
        Fixture {
            server,
            dir,
            store: Store::in_memory().unwrap(),
            assignment,
            client,
        }
    }

    /// (Re)mounts the assignment, its submissions, and the file routes.
    async fn mount(server: &MockServer, submissions: &serde_json::Value) {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2/submissions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(submissions))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/assignments/2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": 2, "name": "Lab", "description": "<p>Do it</p>"})),
            )
            .mount(server)
            .await;
        for (file, body) in [("a", &b"print(1)"[..]), ("b", &b"{}"[..])] {
            Mock::given(path(format!("/files/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
                .mount(server)
                .await;
        }
    }

    fn attachment(server: &MockServer, id: u64, file: &str, name: &str) -> serde_json::Value {
        json!({"id": id, "display_name": name, "url": format!("{}/files/{file}", server.uri()),
               "size": 8, "updated_at": "2026-11-01T00:00:00Z"})
    }

    async fn run(f: &Fixture) -> (FetchSummary, Vec<FetchEvent>) {
        let events = Mutex::new(Vec::new());
        let summary = fetch_assignment(
            &f.client,
            &f.store,
            &f.assignment,
            4,
            &CancellationToken::new(),
            |e| events.lock().unwrap().push(e),
        )
        .await
        .unwrap();
        (summary, events.into_inner().unwrap())
    }

    #[tokio::test]
    async fn fetches_files_roster_and_skips_unchanged() {
        let f = fixture().await;
        let subs = json!([
            {"user_id": 10, "user": {"id": 10, "name": "Ada Lovelace", "sortable_name": "Lovelace, Ada"},
             "workflow_state": "submitted", "late": true,
             "attachments": [attachment(&f.server, 1, "a", "lab.py"), attachment(&f.server, 2, "b", "lab.py")]},
            {"user_id": 11, "user": {"id": 11, "name": "Alan Turing"}, "body": "<p>essay</p>",
             "workflow_state": "submitted"},
            {"user_id": 12, "user": {"id": 12, "name": "Grace Hopper"}, "workflow_state": "unsubmitted",
             "missing": true}
        ]);
        mount(&f.server, &subs).await;

        let (summary, events) = run(&f).await;
        assert_eq!(
            (summary.downloaded, summary.no_submission, summary.failed),
            (2, 1, 0)
        );
        assert_eq!(events[0], FetchEvent::Listed { total: 3 });
        let raw = f.assignment.raw_dir();
        assert_eq!(std::fs::read(raw.join("10/lab.py")).unwrap(), b"print(1)");
        assert_eq!(std::fs::read(raw.join("10/lab (2).py")).unwrap(), b"{}");
        assert_eq!(
            std::fs::read_to_string(raw.join("11").join(BODY_FILE)).unwrap(),
            "<p>essay</p>"
        );
        assert!(!raw.join("12").exists());
        assert_eq!(
            std::fs::read_to_string(f.assignment.dir.join(DESCRIPTION_FILE)).unwrap(),
            "<p>Do it</p>"
        );

        let roster = f.store.students(1).unwrap();
        assert_eq!(roster.len(), 3);
        let subs_meta = f.store.submissions(2).unwrap();
        assert!(subs_meta.iter().any(|s| s.student_id == 10 && s.late));
        assert!(subs_meta.iter().any(|s| s.student_id == 12 && s.missing));

        let (again, _) = run(&f).await;
        assert_eq!((again.downloaded, again.unchanged), (0, 2));
    }

    #[tokio::test]
    async fn a_discussion_gives_each_poster_their_entries_with_context() {
        let mut f = fixture().await;
        let ws = Workspace::open(f.assignment.dir.ancestors().nth(3).unwrap()).unwrap();
        f.assignment = ws
            .set_source(&f.assignment, WorkSource::Discussion { topic_id: 5 })
            .unwrap();
        let subs = json!([
            {"user_id": 10, "user": {"id": 10, "name": "Ada Lovelace"},
             "cached_due_date": "2026-11-05T04:59:00Z", "workflow_state": "unsubmitted"},
            {"user_id": 11, "user": {"id": 11, "name": "Alan Turing"}, "workflow_state": "unsubmitted"},
            {"user_id": 12, "user": {"id": 12, "name": "Grace Hopper"}, "workflow_state": "unsubmitted"}
        ]);
        mount(&f.server, &subs).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"id": 5, "title": "Week 1", "message": "<p>Discuss.</p>"}),
                ),
            )
            .mount(&f.server)
            .await;
        let view = |reply: &str| {
            json!({
                "participants": [{"id": 10, "display_name": "Ada Lovelace"},
                                 {"id": 11, "display_name": "Alan Turing"},
                                 {"id": 99, "display_name": "The TA"}],
                "view": [
                    {"id": 1, "user_id": 11, "message": "<p>Alan's post</p>",
                     "created_at": "2026-11-01T10:00:00Z", "replies": [
                        {"id": 2, "user_id": 10, "message": reply,
                         "created_at": "2026-11-02T10:00:00Z"}
                    ]},
                    {"id": 3, "user_id": 99, "message": "Nice work, all.",
                     "created_at": "2026-11-03T10:00:00Z"}
                ]
            })
        };
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5/view"))
            .respond_with(ResponseTemplate::new(200).set_body_json(view("<p>Good point</p>")))
            .mount(&f.server)
            .await;

        let (summary, _) = run(&f).await;
        assert_eq!((summary.downloaded, summary.no_submission), (2, 1));
        let raw = f.assignment.raw_dir();
        let ada: discussion::Posts = serde_json::from_str(
            &std::fs::read_to_string(raw.join("10").join(discussion::FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(ada.topic, "Week 1");
        assert_eq!(ada.due_at.as_deref(), Some("2026-11-05T04:59:00Z"));
        assert_eq!(ada.entries.len(), 1);
        let parent = ada.entries[0].parent.as_ref().unwrap();
        assert_eq!(parent.author, "Alan Turing");
        assert!(!raw.join("12").exists(), "Grace never posted");
        assert!(!raw.join("99").exists(), "only students are graded");
        let description = std::fs::read_to_string(f.assignment.dir.join(DESCRIPTION_FILE)).unwrap();
        assert!(description.starts_with("<h1>Week 1</h1>\n<p>Discuss.</p>"));
        assert!(
            description.contains("<p>Do it</p>"),
            "the assignment's own text is kept"
        );
        let thread: discussion::Thread = serde_json::from_str(
            &std::fs::read_to_string(f.assignment.dir.join(discussion::THREAD_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(thread.entries.len(), 3);

        let (again, _) = run(&f).await;
        assert_eq!((again.downloaded, again.unchanged), (0, 2));

        // Editing a reply fetches that student again.
        mount(&f.server, &subs).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"id": 5, "title": "Week 1", "message": "<p>Discuss.</p>"}),
                ),
            )
            .mount(&f.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5/view"))
            .respond_with(ResponseTemplate::new(200).set_body_json(view("<p>Better point</p>")))
            .mount(&f.server)
            .await;
        let (edited, _) = run(&f).await;
        assert_eq!((edited.downloaded, edited.unchanged), (1, 1));
    }

    #[tokio::test]
    async fn a_topic_without_an_assignment_reads_the_course_roster() {
        let f = fixture().await;
        let ws = Workspace::open(f.assignment.dir.ancestors().nth(3).unwrap()).unwrap();
        let course = ws.course(f.assignment.course_id).unwrap();
        let topic = ws.add_standalone_topic(&course, 5, "Week 1").unwrap();
        assert!(topic.standalone);
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/users"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 10, "name": "Ada Lovelace"},
                {"id": 12, "name": "Grace Hopper"}
            ])))
            .mount(&f.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": 5, "title": "Week 1", "message": "<p>Talk.</p>"})),
            )
            .mount(&f.server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/discussion_topics/5/view"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "participants": [{"id": 10, "display_name": "Ada Lovelace"}],
                "view": [{"id": 1, "user_id": 10, "message": "<p>Hi</p>",
                          "created_at": "2026-11-01T10:00:00Z"}]
            })))
            .mount(&f.server)
            .await;
        let summary = fetch_assignment(
            &f.client,
            &f.store,
            &topic,
            2,
            &CancellationToken::new(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!((summary.downloaded, summary.no_submission), (1, 1));
        let subs = f.store.submissions(5).unwrap();
        let ada = subs.iter().find(|s| s.student_id == 10).unwrap();
        assert_eq!(ada.submitted_at.as_deref(), Some("2026-11-01T10:00:00Z"));
        assert!(
            subs.iter()
                .any(|s| s.student_id == 12 && s.submitted_at.is_none())
        );
        let description = std::fs::read_to_string(topic.dir.join(DESCRIPTION_FILE)).unwrap();
        assert_eq!(description, "<h1>Week 1</h1>\n<p>Talk.</p>");
    }

    #[tokio::test]
    async fn withdrawn_submissions_are_removed_and_empty_listing_keeps_files() {
        let f = fixture().await;
        let first = json!([
            {"user_id": 10, "body": "a", "workflow_state": "submitted"},
            {"user_id": 11, "body": "b", "workflow_state": "submitted"}
        ]);
        mount(&f.server, &first).await;
        run(&f).await;
        let raw = f.assignment.raw_dir();
        assert!(raw.join("11").exists());

        let second = json!([
            {"user_id": 10, "body": "a2", "workflow_state": "submitted"},
            {"user_id": 11, "workflow_state": "unsubmitted"}
        ]);
        mount(&f.server, &second).await;
        let (summary, _) = run(&f).await;
        assert_eq!((summary.downloaded, summary.removed), (1, 1));
        assert!(!raw.join("11").exists());
        assert_eq!(
            std::fs::read_to_string(raw.join("10").join(BODY_FILE)).unwrap(),
            "a2"
        );

        mount(&f.server, &json!([])).await;
        let (summary, _) = run(&f).await;
        assert!(summary.kept_existing);
        assert!(raw.join("10").exists());
        assert_eq!(
            f.store.submissions(2).unwrap().len(),
            2,
            "an empty listing must not wipe cached rows"
        );
    }

    #[tokio::test]
    async fn failed_download_is_reported_per_student() {
        let f = fixture().await;
        let subs = json!([{"user_id": 10, "workflow_state": "submitted",
            "attachments": [{"id": 1, "display_name": "x.py",
                             "url": format!("{}/files/gone", f.server.uri())}]}]);
        mount(&f.server, &subs).await;
        let (summary, events) = run(&f).await;
        assert_eq!(summary.failed, 1);
        assert!(matches!(
            &events[1],
            FetchEvent::Student {
                outcome: StudentOutcome::Failed(_),
                ..
            }
        ));
        let stored = f.store.stage_results(2, Stage::Fetch).unwrap();
        assert!(stored[0].outcome.is_err());
    }

    #[tokio::test]
    async fn cancelled_fetch_skips_students() {
        let f = fixture().await;
        mount(&f.server, &json!([{"user_id": 10, "body": "a"}])).await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let summary = fetch_assignment(&f.client, &f.store, &f.assignment, 1, &cancel, |_| {})
            .await
            .unwrap();
        assert!(summary.cancelled);
        assert_eq!(summary.downloaded, 0);
        assert!(!f.assignment.raw_dir().join("10").exists());
    }

    #[tokio::test]
    async fn a_classic_quiz_fetch_reads_every_answer_from_canvas() {
        let mut f = fixture().await;
        let ws = Workspace::open(f.dir.path()).unwrap();
        f.assignment = ws
            .set_source(&f.assignment, WorkSource::Quiz { quiz_id: Some(5) })
            .unwrap();
        // A student whose answers a report no longer holds loses them.
        let gone = f.assignment.raw_dir().join("12");
        std::fs::create_dir_all(&gone).unwrap();
        mount(
            &f.server,
            &json!([
                {"user_id": 10, "user": {"id": 10, "name": "Test Student", "sortable_name": ""},
                 "workflow_state": "pending_review", "submitted_at": "2026-11-01T00:00:00Z",
                 "submission_history": [{"attempt": 1, "submitted_at": "2026-11-01T00:00:00Z",
                    "submission_data": [{"question_id": 71, "text": "<p>It senses.</p>", "points": 0}]}]},
                {"user_id": 11, "user": {"id": 11, "name": "Alan Turing"}, "workflow_state": "unsubmitted",
                 "submission_history": [{"attempt": null, "submission_data": null}]}
            ]),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/courses/1/quizzes/5/questions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 71, "position": 1, "question_type": "essay_question",
                 "question_text": "<p>Define an agent.</p>", "points_possible": 4}
            ])))
            .mount(&f.server)
            .await;

        let (summary, events) = run(&f).await;
        assert_eq!(
            (summary.quiz, summary.quiz_answers, summary.downloaded),
            (true, Some(1), 1)
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, FetchEvent::Student { student_id: 10, .. }))
        );
        let questions: tata_core::quiz::Questions = serde_json::from_str(
            &std::fs::read_to_string(f.assignment.dir.join(tata_core::quiz::QUESTIONS_FILE))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(questions.slots[0].label, "Q1");
        let answers: tata_core::quiz::Answers = serde_json::from_str(
            &std::fs::read_to_string(
                f.assignment
                    .raw_dir()
                    .join("10")
                    .join(tata_core::quiz::FILE),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            answers.answers[0].answer.as_deref(),
            Some("<p>It senses.</p>")
        );
        assert!(!gone.exists());
        assert!(
            !f.assignment.raw_dir().join("11").exists(),
            "no attempt, no answers"
        );
    }
}
