//! Convert → grade → score on a real workspace with a mocked LLM endpoint.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::sync::{Arc, Mutex};

use pretty_assertions::assert_eq;
use serde_json::json;
use tata_core::{
    provider::Provider,
    store::{GradeOverride, Source, Stage as StoreStage},
    workspace::{Assignment, LibraryKind, Workspace},
};
use tata_pipeline::{Event, GradeScope, ItemStatus, Pipeline, Secrets, Sink, Stage, Summary};
use tokio_util::sync::CancellationToken;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::path};

struct NoSecrets;

impl Secrets for NoSecrets {
    fn canvas_token(&self) -> Option<String> {
        None
    }
    fn provider_key(&self, _: &Provider) -> Option<String> {
        None
    }
}

/// Grades "correct" unless the student text contains "WRONG"; fails with
/// HTTP 400 when it contains "BREAK".
struct FakeModel {
    calls: Arc<Mutex<usize>>,
}

impl Respond for FakeModel {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        *self.calls.lock().unwrap() += 1;
        let body = String::from_utf8_lossy(&request.body);
        if body.contains("BREAK") {
            return ResponseTemplate::new(400)
                .set_body_json(json!({"error": {"message": "bad input"}}));
        }
        let rating = if body.contains("WRONG") {
            "incorrect"
        } else {
            "correct"
        };
        let reply = json!({
            "q1": {"chain_of_thought": "checked", "rating": rating, "feedback": "Nice."},
            "style": {"chain_of_thought": "checked", "rating": "partial", "feedback": null}
        });
        ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}],
            "usage": {"prompt_tokens": 100, "completion_tokens": 20}
        }))
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    _server: MockServer,
    calls: Arc<Mutex<usize>>,
    pipeline: Pipeline,
    assignment: Assignment,
    events: Arc<Mutex<Vec<Event>>>,
    sink: Sink,
}

async fn fixture() -> Fixture {
    let server = MockServer::start().await;
    let calls = Arc::new(Mutex::new(0));
    Mock::given(path("/v1/chat/completions"))
        .respond_with(FakeModel {
            calls: Arc::clone(&calls),
        })
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::init(dir.path()).unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Provider, "mock"),
        format!(
            "base_url = '{}/v1'\nmodel = 'm'\nmode = 'json'\n",
            server.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Rubric, "lab"),
        "[[criterion]]\nname = 'Q1'\ndesc = 'Loads data'\nrating = 'binary'\npts = 6\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'ternary'\npts = 4\n",
    )
    .unwrap();
    let course = ws.add_course(1, "Course").unwrap();
    let assignment = ws.add_assignment(&course, 2, "Lab").unwrap();
    std::fs::write(
        assignment.config_path(),
        "[assignment]\nid = 2\nname = 'Lab'\n[grading]\nrubric = 'lab'\nprovider = 'mock'\nmax_parallel = 2\n",
    )
    .unwrap();
    for (student, text) in [(10, "print('ok')"), (11, "WRONG answer"), (12, "BREAK")] {
        let raw = assignment.raw_dir().join(student.to_string());
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::write(raw.join("lab.py"), text).unwrap();
    }

    let pipeline = Pipeline::open(ws, Arc::new(NoSecrets), Source::Cli).unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink: Sink = {
        let events = Arc::clone(&events);
        Arc::new(move |e| events.lock().unwrap().push(e))
    };
    Fixture {
        _dir: dir,
        _server: server,
        calls,
        pipeline,
        assignment,
        events,
        sink,
    }
}

impl Fixture {
    async fn run(&self, stages: &[Stage]) -> Vec<(Stage, Summary)> {
        self.pipeline
            .run_stages(
                stages,
                &self.assignment,
                &CancellationToken::new(),
                &self.sink,
            )
            .await
            .unwrap()
    }

    fn statuses(&self, stage: Stage) -> Vec<(u64, ItemStatus)> {
        let mut out: Vec<_> = self
            .events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::Item {
                    stage: s,
                    student_id,
                    status,
                } if *s == stage => Some((*student_id, status.clone())),
                _ => None,
            })
            .collect();
        out.sort_by_key(|(id, _)| *id);
        out
    }
}

#[tokio::test]
async fn convert_grade_score_end_to_end() {
    let f = fixture().await;
    let results = f.run(&[Stage::Convert, Stage::Grade, Stage::Score]).await;
    let summaries: Vec<_> = results
        .iter()
        .map(|(_, s)| (s.done, s.cached, s.failed))
        .collect();
    assert_eq!(summaries, [(3, 0, 0), (2, 0, 1), (2, 0, 0)]);

    let processed = std::fs::read_to_string(f.assignment.processed_dir().join("10.md")).unwrap();
    assert_eq!(processed, "```python\nprint('ok')\n```");

    let grades = f.statuses(Stage::Grade);
    // binary correct 6 + ternary partial 2 = 8; incorrect → 0 + 2 = 2.
    assert_eq!(
        grades[0].1,
        ItemStatus::Done {
            detail: Some("8.0/10.0".into())
        }
    );
    assert_eq!(
        grades[1].1,
        ItemStatus::Done {
            detail: Some("2.0/10.0".into())
        }
    );
    assert!(
        matches!(&grades[2].1, ItemStatus::Failed(m) if m.contains("bad input")),
        "{grades:?}"
    );

    let report = std::fs::read_to_string(f.assignment.dir.join("scored/10.md")).unwrap();
    assert!(report.contains("### Q1 (6.0/6 pts)"), "{report}");
    assert!(report.ends_with("### Total Score: 8.0/10.0"));
    assert!(!f.assignment.dir.join("scored/12.md").exists());

    // Nothing changed: everything is cached, and the model is not called again
    // except to retry the student that failed.
    let calls_before = *f.calls.lock().unwrap();
    let again = f.run(&[Stage::Convert, Stage::Grade]).await;
    assert_eq!(
        (again[0].1.cached, again[1].1.cached, again[1].1.failed),
        (3, 2, 1)
    );
    assert_eq!(*f.calls.lock().unwrap(), calls_before + 1);
}

#[tokio::test]
async fn forced_grades_ignore_the_cache_and_one_student_can_be_targeted() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    let calls = *f.calls.lock().unwrap();

    // Unchanged inputs: only the failed student reaches the model again.
    let again = f.run(&[Stage::Grade]).await;
    assert_eq!((again[0].1.cached, again[0].1.failed), (2, 1));
    assert_eq!(*f.calls.lock().unwrap(), calls + 1);

    let forced = f
        .pipeline
        .run_stages_with(
            &[Stage::Grade],
            &f.assignment,
            GradeScope {
                force: true,
                ..GradeScope::default()
            },
            &CancellationToken::new(),
            &f.sink,
        )
        .await
        .unwrap();
    assert_eq!(
        (forced[0].1.done, forced[0].1.cached, forced[0].1.failed),
        (2, 0, 1)
    );
    assert_eq!(*f.calls.lock().unwrap(), calls + 1 + 3);

    let before = *f.calls.lock().unwrap();
    let one = f
        .pipeline
        .run_stages_with(
            &[Stage::Grade],
            &f.assignment,
            GradeScope {
                students: vec![11],
                ..GradeScope::default()
            },
            &CancellationToken::new(),
            &f.sink,
        )
        .await
        .unwrap();
    assert_eq!((one[0].1.done, one[0].1.cached, one[0].1.failed), (1, 0, 0));
    let started = f.events.lock().unwrap().iter().rev().find_map(|e| match e {
        Event::StageStarted {
            stage: Stage::Grade,
            total,
        } => Some(*total),
        _ => None,
    });
    assert_eq!(started, Some(1), "only the targeted student is offered");
    assert_eq!(*f.calls.lock().unwrap(), before + 1);
}

impl Fixture {
    /// Runs the grade stage with `scope`; the students it offered, and its
    /// summary.
    async fn grade(&self, scope: GradeScope) -> Result<(usize, Summary), String> {
        let out = self
            .pipeline
            .run_stages_with(
                &[Stage::Grade],
                &self.assignment,
                scope,
                &CancellationToken::new(),
                &self.sink,
            )
            .await
            .map_err(|e| e.to_string())?;
        let offered = self
            .events
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                Event::StageStarted {
                    stage: Stage::Grade,
                    total,
                } => Some(*total),
                _ => None,
            })
            .unwrap();
        Ok((offered, out[0].1))
    }
}

#[tokio::test]
async fn several_students_can_be_targeted_at_once() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    let before = *f.calls.lock().unwrap();
    let (offered, summary) = f
        .grade(GradeScope {
            students: vec![10, 11],
            ..GradeScope::default()
        })
        .await
        .unwrap();
    assert_eq!((offered, summary.done, summary.cached), (2, 2, 0));
    assert_eq!(*f.calls.lock().unwrap(), before + 2, "both are forced");

    let err = f
        .grade(GradeScope {
            students: vec![10, 99],
            ..GradeScope::default()
        })
        .await
        .unwrap_err();
    assert_eq!(
        err, "student 99 has no converted submission; run fetch and convert first",
        "every id is checked, not only the first"
    );
}

/// After a model change every hash is stale, but only students never graded
/// successfully should reach the model.
#[tokio::test]
async fn unscored_grades_only_students_without_a_grade() {
    use tata_core::store::Stage as StoreStage;

    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    // 10 is graded, 11 has no result at all, 12 failed.
    f.pipeline
        .store
        .invalidate(f.assignment.id, StoreStage::Grade, Some(11))
        .unwrap();
    let before = *f.calls.lock().unwrap();
    let (offered, summary) = f
        .grade(GradeScope {
            unscored: true,
            ..GradeScope::default()
        })
        .await
        .unwrap();
    assert_eq!(offered, 2, "10 keeps its grade and is not offered");
    assert_eq!((summary.done, summary.failed), (1, 1));
    assert_eq!(*f.calls.lock().unwrap(), before + 2);

    // With ids: only those of them without a grade; unknown ids still fail.
    let (offered, _) = f
        .grade(GradeScope {
            unscored: true,
            students: vec![10, 12],
            ..GradeScope::default()
        })
        .await
        .unwrap();
    assert_eq!(offered, 1, "only 12, which failed");
    let err = f
        .grade(GradeScope {
            unscored: true,
            students: vec![99],
            ..GradeScope::default()
        })
        .await
        .unwrap_err();
    assert!(
        err.starts_with("student 99 has no converted submission"),
        "{err}"
    );
}

#[tokio::test]
async fn targeting_a_student_without_a_converted_submission_fails_clearly() {
    let f = fixture().await;
    let err = f
        .pipeline
        .run_stages_with(
            &[Stage::Grade],
            &f.assignment,
            GradeScope {
                students: vec![99],
                ..GradeScope::default()
            },
            &CancellationToken::new(),
            &f.sink,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "student 99 has no converted submission; run fetch and convert first"
    );
}

#[tokio::test]
async fn an_unconvertible_file_fails_convert_instead_of_becoming_a_stub() {
    let f = fixture().await;
    let raw = f.assignment.raw_dir().join("13");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("lab"), [0u8, 1, 2, 3]).unwrap();
    f.run(&[Stage::Convert]).await;
    let status = f
        .statuses(Stage::Convert)
        .into_iter()
        .find(|(id, _)| *id == 13)
        .unwrap()
        .1;
    assert!(
        matches!(&status, ItemStatus::Failed(m) if m.contains("student 13") && m.contains("could not be converted")),
        "{status:?}"
    );
    assert!(!f.assignment.processed_dir().join("13.md").exists());

    f.run(&[Stage::Grade]).await;
    assert!(
        f.statuses(Stage::Grade).iter().all(|(id, _)| *id != 13),
        "a failed conversion must not reach the model"
    );
}

#[tokio::test]
async fn a_stub_processed_document_is_refused_by_grade() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    let calls = *f.calls.lock().unwrap();
    for student in [10, 11, 12] {
        let path = f.assignment.processed_dir().join(format!("{student}.md"));
        let _ = std::fs::remove_file(path);
    }
    std::fs::write(
        f.assignment.processed_dir().join("13.md"),
        "## lab.ipynb\n\n\
         *[lab.ipynb could not be converted: extension-less files are not supported]*",
    )
    .unwrap();
    f.run(&[Stage::Grade]).await;
    let status = f
        .statuses(Stage::Grade)
        .into_iter()
        .find(|(id, _)| *id == 13)
        .unwrap()
        .1;
    assert!(
        matches!(&status, ItemStatus::Failed(m) if m.contains("student 13") && m.contains("extension-less")),
        "{status:?}"
    );
    assert_eq!(
        *f.calls.lock().unwrap(),
        calls,
        "the model must not be called for a stub"
    );
}

#[tokio::test]
async fn a_refused_grade_is_stored_as_a_failure() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    assert!(student_is_publishable(&f, 10));

    // A stub left by a failed conversion has nothing to grade.
    std::fs::write(
        f.assignment.processed_dir().join("10.md"),
        "*[lab.py could not be converted: boom]*",
    )
    .unwrap();
    f.run(&[Stage::Grade]).await;

    let stored = f
        .pipeline
        .store
        .stage_results(2, StoreStage::Grade)
        .unwrap()
        .into_iter()
        .find(|r| r.student_id == 10)
        .unwrap()
        .outcome;
    assert!(
        matches!(&stored, Err(e) if e.contains("no usable text")),
        "status must show the refusal: {stored:?}"
    );
    assert!(
        !student_is_publishable(&f, 10),
        "the old grade must not publish"
    );
}

#[tokio::test]
async fn a_conversion_that_starts_failing_drops_the_old_grade() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;
    assert!(student_is_publishable(&f, 10));

    // The only file becomes empty: conversion is refused.
    std::fs::write(f.assignment.raw_dir().join("10").join("lab.py"), "").unwrap();
    f.run(&[Stage::Convert]).await;

    let status = f
        .statuses(Stage::Convert)
        .into_iter()
        .rev()
        .find(|(id, _)| *id == 10)
        .unwrap()
        .1;
    assert!(
        matches!(&status, ItemStatus::Failed(m) if m.contains("student 10") && m.contains("empty")),
        "{status:?}"
    );
    assert!(!f.assignment.processed_dir().join("10.md").exists());
    assert!(
        !student_is_publishable(&f, 10),
        "a student whose conversion failed must not keep a publishable grade"
    );
}

/// Whether the student has a grade `effective_grades` would publish.
fn student_is_publishable(f: &Fixture, student_id: u64) -> bool {
    tata_pipeline::load_grades(&f.pipeline, 2)
        .unwrap()
        .iter()
        .any(|(id, _)| *id == student_id)
}

#[tokio::test]
async fn prompt_edits_regrade_and_overrides_rescore() {
    let f = fixture().await;
    f.run(&[Stage::Convert, Stage::Grade]).await;

    let prompt = f
        .pipeline
        .workspace
        .library_path(LibraryKind::Prompt, "system");
    std::fs::write(&prompt, "Be strict.").unwrap();
    let regraded = f.run(&[Stage::Grade]).await;
    assert_eq!((regraded[0].1.done, regraded[0].1.cached), (2, 0));

    f.pipeline
        .store
        .set_override(
            2,
            11,
            &GradeOverride {
                criterion: "q1".into(),
                rating: Some("correct".into()),
                feedback: Some("Accepted on review.".into()),
                source: Source::Mcp,
                updated_at: 0,
            },
        )
        .unwrap();
    f.run(&[Stage::Score]).await;
    let report = std::fs::read_to_string(f.assignment.dir.join("scored/11.md")).unwrap();
    assert!(report.contains("Accepted on review."), "{report}");
    assert!(report.ends_with("### Total Score: 8.0/10.0"), "{report}");
}

#[tokio::test]
async fn grading_without_a_rubric_explains_what_is_missing() {
    let f = fixture().await;
    std::fs::write(
        f.assignment.config_path(),
        "[assignment]\nid = 2\nname = 'Lab'\n",
    )
    .unwrap();
    let err = f
        .pipeline
        .run(
            Stage::Grade,
            &f.assignment,
            &CancellationToken::new(),
            &f.sink,
        )
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "choose a rubric before grading");
}

#[tokio::test]
async fn a_second_front_end_cannot_run_the_same_assignment() {
    let f = fixture().await;
    // Another process (pid 1) holds the lock, as the app would while grading.
    f.pipeline.store.lock_run(2, Source::Gui, 1).unwrap();
    let err = f
        .pipeline
        .run(
            Stage::Convert,
            &f.assignment,
            &CancellationToken::new(),
            &f.sink,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("app is already running"), "{err}");
    f.pipeline.store.unlock_run(2, 1).unwrap();
    f.run(&[Stage::Convert]).await;
    assert_eq!(
        f.pipeline.store.run_lock(2).unwrap(),
        None,
        "released after the run"
    );
}

#[tokio::test]
async fn cancelled_runs_do_no_work() {
    let f = fixture().await;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let summary = f
        .pipeline
        .run(Stage::Convert, &f.assignment, &cancel, &f.sink)
        .await
        .unwrap();
    assert!(summary.cancelled);
    assert_eq!(summary.done, 0);
}

/// The desktop app spawns stage runs on a multi-threaded runtime, which
/// needs the future to be `Send` (a borrowed stream once broke this).
#[test]
fn stage_futures_are_send() {
    fn assert_send<T: Send>(_: &T) {}
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let f = runtime.block_on(fixture());
    let cancel = CancellationToken::new();
    let run = f
        .pipeline
        .run_stages(&Stage::ALL, &f.assignment, &cancel, &f.sink);
    assert_send(&run);
}

#[tokio::test]
async fn adopted_grades_stay_current_without_calling_the_model() {
    let f = fixture().await;
    f.run(&[Stage::Convert]).await;
    let grade = |q1: &str| -> tata_core::score::GradeResponse {
        serde_json::from_value(serde_json::json!({
            "q1": {"rating": q1, "feedback": "From v1."},
            "style": {"rating": "correct"}
        }))
        .unwrap()
    };
    let adopted = f
        .pipeline
        .adopt_grades(
            &f.assignment,
            [
                (10, grade("correct")),
                (11, grade("sideways")), // not a binary level
                (99, grade("correct")),  // no submission
            ],
        )
        .unwrap();
    assert_eq!(adopted.adopted, 1);
    let rejected: Vec<u64> = adopted.rejected.iter().map(|(id, _)| *id).collect();
    assert_eq!(rejected, [11, 99]);

    let results = f.run(&[Stage::Grade, Stage::Score]).await;
    assert_eq!((results[0].1.cached, results[0].1.done), (1, 1));
    assert_eq!(
        *f.calls.lock().unwrap(),
        2,
        "only 11 and 12 reach the model"
    );
    let report = std::fs::read_to_string(f.assignment.dir.join("scored/10.md")).unwrap();
    assert!(report.contains("From v1."), "{report}");
    assert!(report.ends_with("### Total Score: 10.0/10.0"), "{report}");

    // A student graded here is never replaced by an adopted grade.
    let again = f
        .pipeline
        .adopt_grades(&f.assignment, [(11, grade("correct"))])
        .unwrap();
    assert_eq!(again.adopted, 0);
}
