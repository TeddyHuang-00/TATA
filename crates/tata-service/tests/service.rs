//! The service API end to end, as an agent or the CLI would use it.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]
// Expected scores are exact binary fractions; the workflow test reads best as one story.
#![allow(clippy::float_cmp, clippy::too_many_lines)]

use std::{sync::Arc, time::Duration};

use pretty_assertions::assert_eq;
use serde_json::json;
use tata_core::{
    provider::Provider,
    store::{Source, Student, Submission},
    workspace::{LibraryKind, Workspace},
};
use tata_pipeline::{Secrets, Sink};
use tata_service::{
    AssignmentKey, ImportRubricOptions, JobState, OverrideRequest, PublishOptions, PublishReport,
    RubricSuggestion, RunOptions, Service, ServiceError, SettingsLevel, SettingsPatch, StageName,
    StageState, StatusRequest, SyncState,
};
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

struct NoSecrets;

impl Secrets for NoSecrets {
    fn canvas_token(&self) -> Option<String> {
        None
    }
    fn provider_key(&self, _: &Provider) -> Option<String> {
        None
    }
}

const KEY: AssignmentKey = AssignmentKey {
    course_id: 1,
    assignment_id: 2,
};

async fn fixture() -> (tempfile::TempDir, MockServer, Service) {
    let server = MockServer::start().await;
    let reply = json!({
        "q1": {"chain_of_thought": "fine", "rating": "correct", "feedback": "Nice."},
        "style": {"chain_of_thought": "ok", "rating": "partial", "feedback": "Name variables."}
    });
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
        })))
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
    let raw = assignment.raw_dir().join("10");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("lab.py"), "print('ok')").unwrap();

    let service = Service::open(dir.path(), Arc::new(NoSecrets), Source::Mcp).unwrap();
    let store = &service.pipeline().store;
    store
        .upsert_students(
            1,
            &[
                Student {
                    id: 10,
                    name: "Ada Lovelace".into(),
                    sortable_name: "Lovelace, Ada".into(),
                    alias: None,
                },
                Student {
                    id: 11,
                    name: "Alan Turing".into(),
                    sortable_name: "Turing, Alan".into(),
                    alias: None,
                },
            ],
        )
        .unwrap();
    store
        .upsert_submissions(
            2,
            &[
                Submission {
                    student_id: 10,
                    submitted_at: Some("2026-11-01T00:00:00Z".into()),
                    ..Submission::default()
                },
                Submission {
                    student_id: 11,
                    missing: true,
                    ..Submission::default()
                },
            ],
        )
        .unwrap();
    (dir, server, service)
}

/// Sends the way every front end must: after a dry run with the same
/// options, passing its plan id.
trait SendReviewed {
    async fn send_reviewed(
        &self,
        key: AssignmentKey,
        options: PublishOptions,
    ) -> Result<PublishReport, ServiceError>;
}

impl SendReviewed for Service {
    async fn send_reviewed(
        &self,
        key: AssignmentKey,
        options: PublishOptions,
    ) -> Result<PublishReport, ServiceError> {
        let dry = self
            .publish_grades(
                key,
                PublishOptions {
                    confirm: false,
                    ..options.clone()
                },
            )
            .await?;
        self.publish_grades(
            key,
            PublishOptions {
                plan_id: Some(dry.plan_id),
                ..options
            },
        )
        .await
    }
}

async fn wait(service: &Service, job_id: u64) -> tata_service::JobStatus {
    for _ in 0..200 {
        let status = service.job_status(job_id).unwrap();
        if status.state != JobState::Running {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job did not finish");
}

#[tokio::test]
async fn agent_workflow_configure_run_inspect_override() {
    let (_dir, _server, service) = fixture().await;

    let status = service.workspace_status().unwrap();
    assert_eq!(status.courses[0].assignments[0].key, KEY);
    assert!(status.rubrics.contains(&"lab".to_owned()));
    assert!(!status.canvas_token_set);
    assert_eq!(status.canvas_token_source, None);

    // Missing rubric/provider is reported, and bad names are refused.
    assert_eq!(service.grading_setup(KEY).unwrap().missing, ["rubric"]);
    let bad = SettingsPatch {
        rubric: Some("nope".into()),
        ..SettingsPatch::default()
    };
    assert!(
        service
            .set_grading_setup(KEY, &bad)
            .unwrap_err()
            .to_string()
            .contains("nope")
    );
    let setup = service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("lab".into()),
                provider: Some("mock".into()),
                prompts: Some(vec!["system".into(), "lab".into()]),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    assert_eq!(setup.missing, Vec::<String>::new());
    assert_eq!(setup.prompts, ["system", "lab"]);

    let job = service
        .start_run(
            KEY,
            vec![StageName::Convert, StageName::Grade, StageName::Score],
            RunOptions::default(),
        )
        .unwrap();
    let done = wait(&service, job.job_id).await;
    assert_eq!(done.state, JobState::Finished, "{done:?}");
    assert_eq!(done.finished_stages.len(), 3);
    assert_eq!(service.jobs().len(), 1);

    let overview = service.assignment_status(KEY).unwrap();
    assert_eq!(overview.running_in, None, "lock released");
    let ada = &overview.students[0];
    assert_eq!((ada.name.as_str(), ada.submitted), ("Ada Lovelace", true));
    assert_eq!(ada.graded, StageState::Done { warnings: vec![] });
    assert_eq!((ada.score, ada.max_score), (Some(8.0), Some(10.0)));
    let alan = &overview.students[1];
    assert!(alan.missing && alan.score.is_none());

    let submission = service.submission(KEY, 10).unwrap();
    assert_eq!(submission.files, ["lab.py"]);
    assert!(submission.markdown.contains("print('ok')"));

    let grade = service.grade(KEY, 10).unwrap();
    assert_eq!(
        grade.criteria[1].levels,
        ["correct", "partial", "incorrect"]
    );
    assert_eq!(grade.criteria[1].model_reasoning.as_deref(), Some("ok"));

    // An agent overrides one criterion; the change is attributed to MCP.
    let edited = service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                rating: Some("Correct".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(edited.total, 10.0);
    let edit = edited.criteria[1].edit.as_ref().unwrap();
    assert_eq!(edit.source, "mcp");
    assert_eq!(edited.criteria[1].model_rating, "partial");

    // Feedback added later keeps the rating edit; clear restores the model.
    let with_feedback = service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                feedback: Some("Clear names.".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(with_feedback.criteria[1].rating, "correct");
    assert_eq!(
        with_feedback.criteria[1].feedback.as_deref(),
        Some("Clear names.")
    );
    // Picking the model's own rating again restores it and keeps the feedback.
    let restored = service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                rating: Some("partial".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(restored.total, 8.0);
    assert!(restored.criteria[1].edit.is_some());
    assert_eq!(
        restored.criteria[1].feedback.as_deref(),
        Some("Clear names.")
    );
    let cleared = service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                clear: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(cleared.total, 8.0);

    let class = service.analysis(KEY).unwrap();
    assert_eq!((class.graded, class.mean, class.max_points), (1, 8.0, 10.0));
    assert_eq!(class.bands[1], ("80-89".to_owned(), 1));
    assert_eq!(
        class.criteria[1].ratings,
        [
            ("correct".to_owned(), 0),
            ("partial".to_owned(), 1),
            ("incorrect".to_owned(), 0)
        ]
    );
    assert_eq!(class.criteria[0].full_credit, 100.0);

    for bad in [
        OverrideRequest {
            criterion: "nope".into(),
            rating: Some("correct".into()),
            ..Default::default()
        },
        OverrideRequest {
            criterion: "q1".into(),
            rating: Some("partial".into()),
            ..Default::default()
        },
    ] {
        let err = service.set_override(KEY, 10, &bad).unwrap_err().to_string();
        assert!(
            err.contains("expected one of") || err.contains("use one of"),
            "{err}"
        );
    }
}

#[tokio::test]
async fn rubrics_are_validated_before_saving() {
    let (_dir, _server, service) = fixture().await;
    let problems = Service::validate_rubric(
        "[[criterion]]\nname = 'X'\ndesc = 'd'\nrating = 'binary'\npts = -1\n",
    );
    assert_eq!(problems.len(), 1);
    assert!(service.save_rubric("bad", "nonsense = [").is_err());
    let view = service
        .save_rubric(
            "quiz 1",
            "[[criterion]]\nname = 'Q1'\ndesc = 'd'\nrating = 'likert'\npts = 5\n",
        )
        .unwrap();
    assert_eq!(
        (view.max_points, view.criteria[0].scale.as_str()),
        (5.0, "likert")
    );
    assert_eq!(service.rubric("quiz 1").unwrap().criteria[0].id, "q1");
    assert!(service.save_rubric("../escape", "x = 1").is_err());
}

#[tokio::test]
async fn unknown_things_have_helpful_errors() {
    let (_dir, _server, service) = fixture().await;
    let other = AssignmentKey {
        course_id: 1,
        assignment_id: 99,
    };
    assert!(
        service
            .assignment_status(other)
            .unwrap_err()
            .to_string()
            .contains("import it first")
    );
    assert!(
        service
            .grade(KEY, 10)
            .unwrap_err()
            .to_string()
            .contains("no rubric")
    );
    assert!(service.job_status(42).is_err());
    assert!("12345/67890".parse::<AssignmentKey>().is_ok());
    assert!("12345".parse::<AssignmentKey>().is_err());
}

#[tokio::test]
async fn similarity_flags_copied_work_but_not_the_instructions() {
    let (dir, _server, service) = fixture().await;
    let assignment = dir.path().join("courses/1/2");
    let prompt =
        "Explain in your own words why accuracy alone is not a sufficient measure of a model.";
    std::fs::write(
        assignment.join("description.html"),
        format!("<p>{prompt}</p>"),
    )
    .unwrap();
    let copied = "Accuracy hides which errors the model makes; a classifier that misses every rare \
                  but dangerous case can still score ninety nine percent on imbalanced data.";
    let processed = assignment.join("processed");
    std::fs::create_dir_all(&processed).unwrap();
    std::fs::write(processed.join("10.md"), format!("{prompt}\n\n{copied}")).unwrap();
    std::fs::write(
        processed.join("11.md"),
        format!("{prompt}\n\nMy answer: {copied}"),
    )
    .unwrap();
    std::fs::write(
        processed.join("12.md"),
        format!("{prompt}\n\nPrecision and recall tell you more than a single number, especially when one class dominates the dataset entirely."),
    )
    .unwrap();

    assert_eq!(service.similarity(KEY, None).unwrap().computed_at, None);
    let report = service.check_similarity(KEY).unwrap();
    assert!(report.computed_at.is_some());
    assert_eq!(report.threshold, 80.0);
    assert_eq!(report.pairs.len(), 1, "{:?}", report.pairs);
    let pair = &report.pairs[0];
    assert_eq!((pair.student_a, pair.name_a.as_str()), (10, "Ada Lovelace"));
    assert!(pair.score > 80.0, "{pair:?}");
    // Everyone repeating the prompt is not evidence of copying.
    let all = service.similarity(KEY, Some(0.0)).unwrap();
    assert!(
        all.pairs
            .iter()
            .all(|p| p.student_b != 12 || p.score < 30.0),
        "{:?}",
        all.pairs
    );

    let cmp = service.compare_pair(KEY, 10, 11).unwrap();
    assert_eq!(cmp.a.matches.len(), 1);
    let (start, end) = cmp.a.matches[0];
    let marked = &cmp.a.markdown[start..end];
    assert!(marked.contains("rare but dangerous"), "{marked}");
    assert!(
        !marked.contains("own words"),
        "the prompt is not highlighted"
    );

    // Text handed out as a template never counts; setting one rechecks.
    let handout = dir.path().join("handout.md");
    std::fs::write(&handout, format!("# Starter\n\n{copied}\n")).unwrap();
    let with = service
        .set_similarity_template(KEY, Some(&handout))
        .unwrap();
    assert_eq!(with.template.as_deref(), Some("handout.md"));
    assert!(assignment.join("template/handout.md").exists());
    assert!(with.pairs.is_empty(), "{:?}", with.pairs);
    let unsupported = dir.path().join("notes.exe");
    std::fs::write(&unsupported, b"MZ").unwrap();
    assert!(
        service
            .set_similarity_template(KEY, Some(&unsupported))
            .is_err()
    );
    let without = service.set_similarity_template(KEY, None).unwrap();
    assert_eq!(without.template, None);
    assert_eq!(without.pairs.len(), 1);

    // The course-wide check covers every assignment it can.
    let course = service.check_course_similarity(KEY.course_id).unwrap();
    assert_eq!(course.assignments.len(), 1);
    assert!(course.unchecked.is_empty(), "{:?}", course.unchecked);
}

struct TokenSecrets;

impl Secrets for TokenSecrets {
    fn canvas_token(&self) -> Option<String> {
        Some("token".into())
    }
    fn provider_key(&self, _: &Provider) -> Option<String> {
        None
    }
}

/// Grades the one submitted student with the mock model, then hands style
/// full marks with feedback (local grade: Q1 3.0 + Style 2.0 = 5.0).
async fn graded(service: &Service) {
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("lab".into()),
                provider: Some("mock".into()),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let job = service
        .start_run(
            KEY,
            vec![StageName::Convert, StageName::Grade],
            RunOptions::default(),
        )
        .unwrap();
    assert_eq!(wait(service, job.job_id).await.state, JobState::Finished);
    service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                rating: Some("correct".into()),
                feedback: Some("Clear names.".into()),
                ..Default::default()
            },
        )
        .unwrap();
}

#[tokio::test]
async fn analyze_writes_json_and_markdown_artifacts() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;

    let analysis = service.write_analysis(KEY).unwrap();
    assert!(analysis.computed_at > 0);
    let logs = dir.path().join("courses/1/2/logs");
    let json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(logs.join("meta_analysis.json")).unwrap())
            .unwrap();
    assert_eq!(json["key"]["course_id"], 1);
    assert_eq!(json["key"]["assignment_id"], 2);
    assert_eq!(json["graded"], 1);
    assert_eq!(json["max_points"], 10.0);
    assert!(json["computed_at"].as_i64().unwrap() > 0);
    let md = std::fs::read_to_string(logs.join("meta_analysis.md")).unwrap();
    assert!(md.contains("1 graded"), "{md}");
    assert!(md.contains("Q1 (6 pts)"), "{md}");
}

#[tokio::test]
async fn a_removed_assignment_keeps_its_grades() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let store = tata_core::store::Store::open(&dir.path().join(".tata/state.db")).unwrap();
    store.lock_run(2, Source::Cli, 1).unwrap();
    let err = service.remove_assignment(KEY).unwrap_err().to_string();
    assert!(err.contains("running"), "{err}");
    store.unlock_run(2, 1).unwrap();

    service.remove_assignment(KEY).unwrap();
    assert!(matches!(
        service.grade(KEY, 10),
        Err(ServiceError::NotFound(_))
    ));
    let ws = Workspace::open(dir.path()).unwrap();
    let course = ws.course(1).unwrap();
    ws.add_assignment(&course, 2, "Lab").unwrap();
    assert_eq!(service.grade(KEY, 10).unwrap().total, 10.0);
    service.remove_course(1).unwrap();
    assert!(service.workspace_status().unwrap().courses.is_empty());
}

#[tokio::test]
async fn export_reuses_the_effective_grade_with_its_override() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;

    // A review shows everywhere, and an edit from outside the app undoes it.
    assert!(service.set_reviewed(KEY, 999, true).is_err());
    assert!(service.set_reviewed(KEY, 10, true).unwrap().reviewed);
    let status = service.assignment_status(KEY).unwrap();
    assert!(
        status
            .students
            .iter()
            .any(|s| s.student_id == 10 && s.reviewed)
    );
    let progress = service.course_progress(1).unwrap();
    let lab = &progress.assignments[0];
    assert_eq!((lab.key, lab.graded, lab.reviewed), (KEY, 1, 1));
    assert_eq!((lab.mean, lab.max_score), (Some(10.0), Some(10.0)));
    assert_eq!((lab.failed, lab.sent), (0, 0));
    let same = OverrideRequest {
        criterion: "style".into(),
        rating: None,
        feedback: None,
        clear: false,
    };
    assert!(!service.set_override(KEY, 10, &same).unwrap().reviewed);

    let manifest = service.export_grades(KEY).unwrap();
    assert_eq!(
        (
            manifest.rubric.as_str(),
            manifest.students,
            manifest.skipped
        ),
        ("lab", 1, 0)
    );
    let write_dir = dir.path().join("courses/1/2/export");
    let exported: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(write_dir.join("10.json")).unwrap()).unwrap();
    assert_eq!(exported["rubric"], "lab");
    assert_eq!(exported["grade"]["total"], 10.0);
    let style = &exported["grade"]["criteria"][1];
    assert_eq!(style["criterion"], "style");
    assert_eq!(style["rating"], "correct", "override applied");
    assert_eq!(style["model_rating"], "partial");
    assert_eq!(style["feedback"], "Clear names.");
    assert_eq!(style["points"], 4.0);
    assert_eq!(style["edit"]["source"], "mcp");
    let stored: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(write_dir.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(stored["students"], 1);
    assert_eq!(stored["rubric"], "lab");
    assert_eq!(stored["key"]["assignment_id"], 2);
}

#[tokio::test]
async fn export_removes_files_the_run_did_not_produce() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let write_dir = dir.path().join("courses/1/2/export");
    service.export_grades(KEY).unwrap();
    std::fs::write(write_dir.join("99.json"), "{}").unwrap();

    let manifest = service.export_grades(KEY).unwrap();
    assert_eq!(manifest.students, 1);
    assert!(!write_dir.join("99.json").exists(), "stale file removed");
    assert!(write_dir.join("10.json").exists());
    assert!(!write_dir.join("11.json").exists(), "ungraded: no file");
}

#[tokio::test]
async fn export_prunes_a_student_who_is_no_longer_ok() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let write_dir = dir.path().join("courses/1/2/export");
    service.export_grades(KEY).unwrap();
    assert!(write_dir.join("10.json").exists());
    // A criterion the stored model answer never covered makes the grade
    // skipped.
    std::fs::write(
        dir.path().join("library/rubrics/lab.toml"),
        "[[criterion]]\nname = 'Q1'\ndesc = 'Loads data'\nrating = 'binary'\npts = 6\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'ternary'\npts = 4\n\
         [[criterion]]\nname = 'Extra'\ndesc = 'Never answered'\nrating = 'binary'\npts = 1\n",
    )
    .unwrap();

    let manifest = service.export_grades(KEY).unwrap();
    assert_eq!((manifest.students, manifest.skipped), (0, 1));
    assert!(!write_dir.join("10.json").exists(), "skipped: no file");
}

#[tokio::test]
async fn settings_issues_are_warnings_not_failures() {
    let (dir, _llm, service) = fixture().await;
    std::fs::write(
        dir.path().join("courses/1/2/assignment.toml"),
        "[assignment]\nid = 2\nname = 'Lab'\n[grading]\nrubric = 'lab'\nprovider = 'mock'\n\
         max_parallel = 0\n",
    )
    .unwrap();

    let issues = service.settings_issues(KEY).unwrap();
    assert!(
        issues
            .iter()
            .any(|i| i.contains("grading.max_parallel") && i.contains("between 1 and 64")),
        "{issues:?}"
    );
    let sink: Sink = Arc::new(|_| {});
    let stages = service
        .run(
            KEY,
            &[StageName::Grade],
            RunOptions::default(),
            &tokio_util::sync::CancellationToken::new(),
            &sink,
        )
        .await
        .unwrap();
    assert_eq!(stages.len(), 1, "run still proceeds");
    // The CLI prints warnings from here; nothing in the report carries them.
    assert_eq!(service.settings_issues(KEY).unwrap(), issues);
}

#[tokio::test]
async fn publishing_is_a_dry_run_until_confirmed_then_verifiable() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;

    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    // The first read is the plan; reads after the PUTs see the posted
    // comments, as Canvas would.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {"_q": {"points": 3.0}, "_s": {"points": 2.0}}},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"}
        ])))
        .up_to_n_times(2)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {
                "_q": {"points": 3.0, "comments": "Nice."},
                "_s": {"points": 2.0, "comments": "Clear names."}
             }},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"}
        ])))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();

    // Dry run: any write would be answered 500 and counted.
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let plan = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    drop((writes, creates));
    assert!(plan.dry_run && plan.outcome.is_none());
    assert_eq!(
        plan.criteria.iter().map(|c| c.points).collect::<Vec<_>>(),
        [3.0, 2.0]
    );
    assert_eq!(plan.grades.len(), 1);
    assert_eq!(
        (plan.grades[0].name.as_str(), plan.grades[0].score),
        ("Ada Lovelace", 5.0),
        "TA edit applied"
    );
    assert!(
        plan.grades[0].changes,
        "same score, but the rubric and its comments are new on Canvas"
    );
    assert_eq!(plan.mark_missing, ["Alan Turing"]);
    assert_eq!(plan.existing_rubric, None);
    assert!(!dir.path().join("courses/1/2/canvas/publish.json").exists());

    Mock::given(method("POST"))
        .and(path("/api/v1/courses/1/rubrics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"rubric": {"id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]}}),
        ))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&canvas)
        .await;
    let done = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                plan_id: Some(plan.plan_id.clone()),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    let outcome = done.outcome.unwrap();
    assert!(!done.dry_run && outcome.created_rubric);
    assert_eq!((outcome.posted, outcome.marked_missing), (1, 1));
    assert_eq!(outcome.posted_ids, vec![10]);
    assert_eq!((outcome.unchanged, outcome.unchanged_ids.len()), (0, 0));
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
    let posted = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.method.as_str() == "PUT" && r.url.path().ends_with("/submissions/10"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&posted.body).unwrap();
    assert_eq!(body["rubric_assessment"]["_s"]["comments"], "Clear names.");

    let manifest_path = dir.path().join("courses/1/2/canvas/publish.json");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["rubric_id"], 9);
    assert_eq!(manifest["criteria"][1]["name"], "Style");
    assert_eq!(manifest["criteria"][1]["criterion_id"], "_s");
    assert_eq!(manifest["submissions"]["10"]["score"], 5.0);
    assert_eq!(manifest["submissions"]["10"]["status"], "posted");
    assert_eq!(manifest["submissions"]["10"]["verified"], true);
    assert_eq!(manifest["posted"], json!([10]));
    assert_eq!(manifest["failed"], json!([]));
    assert!(manifest["published_at"].as_u64().unwrap() > 0);

    // Verify-only works from the attached rubric alone, manifest or not.
    std::fs::remove_file(&manifest_path).unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 5, "rubric_settings": {"id": 9}
        })))
        .with_priority(1)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]
        })))
        .mount(&canvas)
        .await;
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let verified = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                verify_only: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    drop((writes, creates));
    assert!(verified.dry_run);
    assert_eq!(verified.existing_rubric, Some(9));
    let outcome = verified.outcome.unwrap();
    assert_eq!((outcome.posted, outcome.posted_ids.len()), (0, 0));
    assert_eq!(outcome.failed, Vec::<u64>::new());
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
    assert!(!manifest_path.exists(), "verify-only writes no manifest");

    // A quiz takes its score from its questions: a total is sent only when
    // asked for.
    let toml_path = dir.path().join("courses/1/2/assignment.toml");
    let before = std::fs::read_to_string(&toml_path).unwrap();
    std::fs::write(
        &toml_path,
        before.replacen("[assignment]\n", "[assignment]\nkind = \"quiz\"\n", 1),
    )
    .unwrap();
    let quiz = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    assert!(quiz.quiz);
    assert!(
        quiz.blockers
            .iter()
            .any(|b| b.contains("quiz-questions.csv")),
        "{:?}",
        quiz.blockers
    );
    let refused = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                plan_id: Some(quiz.plan_id.clone()),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("--quiz-total"), "{refused}");
    std::fs::write(&toml_path, before).unwrap();
}

/// Canvas whose attached 4-point rubric has nothing in common with the local
/// 10-point one (the v1-era shape).
#[tokio::test]
async fn a_send_must_match_the_reviewed_dry_run() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"}
        ])))
        .mount(&canvas)
        .await;
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    let send = |plan_id: Option<String>| PublishOptions {
        confirm: true,
        plan_id,
        ..PublishOptions::default()
    };
    let err = publisher.publish_grades(KEY, send(None)).await.unwrap_err();
    assert!(err.to_string().contains("review a dry run first"), "{err}");

    let reviewed = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    assert_eq!(reviewed.grades[0].score, 5.0);
    let (options, saved) = publisher.last_publish_plan(KEY).unwrap().unwrap();
    assert_eq!(
        (options, saved.plan_id.as_str()),
        (PublishOptions::default(), reviewed.plan_id.as_str()),
        "the dry run is kept for the CLI's --yes"
    );
    // The model's verdict comes back after review: the score drops.
    service
        .set_override(
            KEY,
            10,
            &OverrideRequest {
                criterion: "style".into(),
                clear: true,
                ..Default::default()
            },
        )
        .unwrap();
    let err = publisher
        .publish_grades(KEY, send(Some(reviewed.plan_id)))
        .await
        .unwrap_err()
        .to_string();
    drop(writes);
    assert!(
        err.contains("plan changed") && err.contains("Ada Lovelace 5 → 4"),
        "{err}"
    );
}

/// Per-student backfill: review several plans, then send each. A later dry
/// run with other options must not replace the review of an earlier one.
#[tokio::test]
async fn each_reviewed_plan_can_be_sent_after_other_dry_runs() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    // Canvas already has these grades, so a send changes nothing.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {
                "_q": {"points": 3.0, "comments": "Nice."},
                "_s": {"points": 2.0, "comments": "Clear names."}
             }},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"}
        ])))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let ada = PublishOptions {
        student: Some(10),
        overwrite: true,
        no_rubric: true,
        ..PublishOptions::default()
    };
    let others = PublishOptions {
        overwrite: true,
        no_rubric: true,
        ..PublishOptions::default()
    };
    let reviewed = publisher.publish_grades(KEY, ada.clone()).await.unwrap();
    publisher.publish_grades(KEY, others.clone()).await.unwrap();

    let (last, _) = publisher.last_publish_plan(KEY).unwrap().unwrap();
    assert_eq!(last, others, "the last dry run is still known");
    let found = publisher
        .reviewed_publish_plan(
            KEY,
            &PublishOptions {
                confirm: true,
                ..ada.clone()
            },
        )
        .unwrap()
        .expect("Ada's review survives the later dry run");
    assert_eq!(found.plan_id, reviewed.plan_id);
    assert!(
        publisher
            .reviewed_publish_plan(KEY, &PublishOptions::default())
            .unwrap()
            .is_none(),
        "no review was made with the default options"
    );

    let sent = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                plan_id: Some(found.plan_id),
                ..ada
            },
        )
        .await
        .unwrap();
    assert!(!sent.dry_run);
    assert_eq!(
        sent.grades.iter().map(|g| g.student_id).collect::<Vec<_>>(),
        [10]
    );
}

/// Grace submitted after the last fetch: nothing local knows about her, so
/// only Canvas can say the plan leaves her out.
#[tokio::test]
async fn a_class_send_is_refused_while_a_submitter_has_no_local_grade() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    let grace = json!({"user_id": 13, "submitted_at": "2026-11-05T23:14:54Z",
        "workflow_state": "submitted", "user": {"id": 13, "name": "Grace Hopper"}});
    // Two plans for the refused send; a plan, a plan, and the pre-write
    // guard for Ada's.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "workflow_state": "submitted"},
            grace,
        ])))
        .up_to_n_times(5)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "workflow_state": "graded",
             "entered_score": 5.0},
            grace,
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let puts = async || -> Vec<String> {
        canvas
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() != "GET")
            .map(|r| r.url.path().to_owned())
            .collect()
    };

    let class = PublishOptions {
        no_rubric: true,
        ..PublishOptions::default()
    };
    let dry = publisher.publish_grades(KEY, class.clone()).await.unwrap();
    assert_eq!(dry.grades.len(), 1);
    assert_eq!(
        serde_json::to_value(&dry.ungraded_submitters).unwrap(),
        json!([{"student_id": 13, "name": "Grace Hopper",
                "submitted_at": "2026-11-05T23:14:54Z"}])
    );
    assert!(
        dry.blockers.iter().any(|b| b.contains("Grace Hopper (13)")),
        "{:?}",
        dry.blockers
    );
    let err = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                plan_id: Some(dry.plan_id),
                ..class.clone()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("Grace Hopper (13)") && err.contains("no local grade"),
        "{err}"
    );
    assert_eq!(puts().await, Vec::<String>::new(), "refused before writing");

    let sent = publisher
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                student: Some(10),
                ..class
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.outcome.unwrap().posted_ids, [10]);
    assert!(
        sent.ungraded_submitters.is_empty(),
        "Ada's run is about Ada"
    );
    assert_eq!(
        puts().await,
        ["/api/v1/courses/1/assignments/2/submissions/10"]
    );
}

/// Canvas wrote 0 on a submission nobody graded.
#[tokio::test]
async fn a_plain_send_leaves_a_placeholder_score_alone() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 9.5}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 0.0,
             "workflow_state": "submitted", "grade_matches_current_submission": false}
        ])))
        .mount(&canvas)
        .await;
    for write in ["PUT", "POST"] {
        Mock::given(method(write))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&canvas)
            .await;
    }
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    for student in [None, Some(10)] {
        let sent = publisher
            .send_reviewed(
                KEY,
                PublishOptions {
                    confirm: true,
                    no_rubric: true,
                    student,
                    ..PublishOptions::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&sent.placeholders).unwrap(),
            json!([{"student_id": 10, "name": "Ada Lovelace", "canvas": 0.0, "planned": 9.5}])
        );
        assert!(sent.hand_graded.is_empty() && sent.grades.is_empty());
        assert_eq!(sent.outcome.unwrap().posted, 0);
    }
    let replacing = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                no_rubric: true,
                overwrite: true,
                student: Some(10),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(replacing.placeholders.is_empty());
    assert_eq!(replacing.grades[0].score, 9.5);
}

#[tokio::test]
async fn publishing_lists_students_it_has_no_current_grade_for() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    // Alan submitted after the run; Ada's grade predates a new criterion.
    service
        .pipeline()
        .store
        .upsert_submissions(
            2,
            &[Submission {
                student_id: 11,
                submitted_at: Some("2026-11-02T00:00:00Z".into()),
                ..Submission::default()
            }],
        )
        .unwrap();
    std::fs::write(
        dir.path().join("library/rubrics/lab.toml"),
        "[[criterion]]\nname = 'Q1'\ndesc = 'Loads data'\nrating = 'binary'\npts = 6\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'ternary'\npts = 4\n\
         [[criterion]]\nname = 'Tests'\ndesc = 'Has tests'\nrating = 'binary'\npts = 2\n",
    )
    .unwrap();
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 12}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": "2026-11-02T00:00:00Z"}
        ])))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let plan = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    assert!(plan.grades.is_empty());
    assert_eq!(
        plan.skipped,
        [
            (
                "Ada Lovelace".to_owned(),
                "the rubric changed after grading; grade again".to_owned()
            ),
            (
                "Alan Turing".to_owned(),
                "submitted but not graded yet".to_owned()
            )
        ]
    );
}

async fn mismatched_rubric_canvas() -> MockServer {
    let canvas = MockServer::start().await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 4,
            "rubric_settings": {"id": 255_862}
        })))
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/255862"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 255_862, "data": [
                {"id": "_one", "description": "Q1", "points": 4.0},
                {"id": "_two", "description": "Style", "points": 0.0}
            ]
        })))
        .mount(&canvas)
        .await;
    // Plan and the drift guard see ungraded rows; reads after the PUTs see
    // the posted score, with no rubric assessment.
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
        ])))
        .up_to_n_times(3)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z",
             "entered_score": 4.0, "workflow_state": "graded"},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"}
        ])))
        .mount(&canvas)
        .await;
    canvas
}

#[tokio::test]
async fn no_rubric_posts_scores_only_despite_a_mismatched_canvas_rubric() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = mismatched_rubric_canvas().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    // Neither a rubric read nor a rubric create may happen.
    Mock::given(wiremock::matchers::method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("PUT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(2)
        .mount(&canvas)
        .await;

    let report = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli)
        .unwrap()
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                no_rubric: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(report.no_rubric);
    assert_eq!(report.existing_rubric, None);
    assert_eq!(report.mark_missing, ["Alan Turing"]);
    let outcome = report.outcome.unwrap();
    assert_eq!(outcome.rubric_id, None);
    assert!(!outcome.created_rubric);
    assert_eq!(outcome.posted_ids, [10]);
    assert_eq!(outcome.marked_missing, 1);
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);

    let requests = canvas.received_requests().await.unwrap();
    assert!(
        !requests.iter().any(|r| r.url.path().contains("/rubrics")),
        "a scores-only publish never reads the Canvas rubric"
    );
    let put = requests
        .iter()
        .find(|r| r.method.as_str() == "PUT" && r.url.path().ends_with("/submissions/10"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&put.body).unwrap();
    assert_eq!(body["submission"]["posted_grade"], "4");
    assert!(
        body.get("rubric_assessment").is_none(),
        "no rubric assessment may be sent: {body}"
    );

    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("courses/1/2/canvas/publish.json")).unwrap(),
    )
    .unwrap();
    assert!(manifest["rubric_id"].is_null(), "{manifest}");
    assert!(manifest["rubric"].is_null(), "{manifest}");
    assert_eq!(manifest["criteria"], json!([]));
    assert_eq!(manifest["submissions"]["10"]["score"], 4.0);
    assert_eq!(manifest["submissions"]["10"]["verified"], true);
}

#[tokio::test]
async fn a_mismatched_canvas_rubric_is_still_refused_without_no_rubric() {
    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = mismatched_rubric_canvas().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(wiremock::matchers::method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&canvas)
        .await;

    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let dry = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    assert!(
        dry.rubric_mismatch.is_some() && dry.blockers.len() == 1,
        "the dry run shows the mismatch and still lists the grades: {dry:?}"
    );
    let err = publisher
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("does not match") && err.contains("4 pts on Canvas"),
        "{err}"
    );
    assert!(!dir.path().join("courses/1/2/canvas/publish.json").exists());
}

#[tokio::test]
async fn ungraded_only_skips_rows_canvas_already_graded() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 5, "rubric_settings": {"id": 9}
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {"_q": {"points": 3.0}, "_s": {"points": 2.0}}},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
        ])))
        .up_to_n_times(2)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {"_q": {"points": 3.0}, "_s": {"points": 2.0}}},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();
    let report = publisher
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                ungraded_only: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report.already_graded, 1);
    assert!(
        report.grades.is_empty(),
        "rows Canvas already graded are not planned: {:?}",
        report.grades.len()
    );
    assert_eq!(report.mark_missing, ["Alan Turing"]);
    let outcome = report.outcome.unwrap();
    assert_eq!((outcome.posted, outcome.posted_ids.len()), (0, 0));
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("courses/1/2/canvas/publish.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        manifest["submissions"]["10"]["status"], "skipped",
        "a row this run never checked is not verified"
    );
    assert_eq!(manifest["submissions"]["10"]["verified"], false);
    let puts: Vec<_> = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PUT")
        .map(|r| r.url.path().to_owned())
        .collect();
    assert_eq!(
        puts,
        ["/api/v1/courses/1/assignments/2/submissions/11"],
        "the graded row is never overwritten"
    );
}

#[tokio::test]
async fn ungraded_only_never_regrades_an_excused_row() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 5, "rubric_settings": {"id": 9}
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]
        })))
        .mount(&canvas)
        .await;
    // Excused: workflow graded, no score.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "excused": true,
             "workflow_state": "graded", "entered_score": null}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&canvas)
        .await;

    let report = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp)
        .unwrap()
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                ungraded_only: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        report.already_graded, 0,
        "an excused row never reaches the plan"
    );
    assert_eq!(
        report.skipped,
        [("Ada Lovelace".to_owned(), "excused on Canvas".to_owned())]
    );
    assert!(
        report.grades.is_empty(),
        "an excused row is graded and must not be regraded"
    );
    let outcome = report.outcome.unwrap();
    assert_eq!(outcome.posted, 0);
}

#[tokio::test]
async fn submissions_report_scores_on_the_canvas_scale() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    // The local rubric is worth 10; Canvas reads the assignment out of 8.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 8}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "points_deducted": 2.0},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"}
        ])))
        .mount(&canvas)
        .await;
    let reader = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();

    let rows = reader.submissions(KEY).await.unwrap();
    let ada = rows.iter().find(|row| row.student_id == 10).unwrap();
    assert_eq!(
        (ada.content_score, ada.final_score),
        (Some(8.0), Some(6.0)),
        "content is the local total rescaled to Canvas points, then the deduction"
    );
    let alan = rows.iter().find(|row| row.student_id == 11).unwrap();
    assert_eq!((alan.content_score, alan.final_score), (None, None));
}

#[tokio::test]
async fn submissions_say_which_submitter_was_never_fetched() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": 2, "name": "Lab", "points_possible": 10})),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": null},
            {"user_id": 13, "submitted_at": "2026-11-05T23:14:54Z"}
        ])))
        .mount(&canvas)
        .await;
    let reader = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let rows = serde_json::to_value(reader.submissions(KEY).await.unwrap()).unwrap();
    let mut marked: Vec<(u64, bool)> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["student_id"].as_u64().unwrap(),
                r["not_fetched"].as_bool().unwrap(),
            )
        })
        .collect();
    marked.sort_unstable();
    assert_eq!(
        marked,
        [(10, false), (11, false), (13, true)],
        "10 is downloaded (not graded yet), 11 never submitted, 13 is new on Canvas"
    );
}

/// Publish rescales a 4×10 local rubric to a 10-point Canvas assignment:
/// each criterion is 2.5, and a ternary partial snaps half-up to 1.5. Four
/// partials are 6.0 as published; the old ratio (20 × 10/40) showed 5.0.
#[tokio::test]
async fn submissions_match_the_scores_publish_would_send() {
    use wiremock::matchers::method;

    let llm = MockServer::start().await;
    let reply = json!({
        "q1": {"chain_of_thought": "ok", "rating": "partial", "feedback": "Half."},
        "q2": {"chain_of_thought": "ok", "rating": "partial", "feedback": "Half."},
        "q3": {"chain_of_thought": "ok", "rating": "partial", "feedback": "Half."},
        "q4": {"chain_of_thought": "ok", "rating": "partial", "feedback": "Half."}
    });
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
        })))
        .mount(&llm)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::init(dir.path()).unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Provider, "mock"),
        format!(
            "base_url = '{}/v1'\nmodel = 'm'\nmode = 'json'\n",
            llm.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Rubric, "four"),
        "[[criterion]]\nname = 'Q1'\ndesc = 'One'\nrating = 'ternary'\npts = 10\n\
         [[criterion]]\nname = 'Q2'\ndesc = 'Two'\nrating = 'ternary'\npts = 10\n\
         [[criterion]]\nname = 'Q3'\ndesc = 'Three'\nrating = 'ternary'\npts = 10\n\
         [[criterion]]\nname = 'Q4'\ndesc = 'Four'\nrating = 'ternary'\npts = 10\n",
    )
    .unwrap();
    let course = ws.add_course(1, "Course").unwrap();
    let assignment = ws.add_assignment(&course, 2, "Lab").unwrap();
    let raw = assignment.raw_dir().join("10");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("lab.py"), "print('ok')").unwrap();

    let service = Service::open(dir.path(), Arc::new(NoSecrets), Source::Mcp).unwrap();
    service
        .pipeline()
        .store
        .upsert_students(
            1,
            &[Student {
                id: 10,
                name: "Ada Lovelace".into(),
                sortable_name: "Lovelace, Ada".into(),
                alias: None,
            }],
        )
        .unwrap();
    service
        .pipeline()
        .store
        .upsert_submissions(
            2,
            &[Submission {
                student_id: 10,
                submitted_at: Some("2026-11-01T00:00:00Z".into()),
                ..Submission::default()
            }],
        )
        .unwrap();
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("four".into()),
                provider: Some("mock".into()),
                prompts: Some(vec!["lab".into()]),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let job = service
        .start_run(
            KEY,
            vec![StageName::Convert, StageName::Grade],
            RunOptions::default(),
        )
        .unwrap();
    let done = wait(&service, job.job_id).await;
    assert_eq!(done.state, JobState::Finished, "{done:?}");

    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 10}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"}
        ])))
        .mount(&canvas)
        .await;

    let reader = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let rows = reader.submissions(KEY).await.unwrap();
    let ada = rows.iter().find(|row| row.student_id == 10).unwrap();
    assert_eq!(
        ada.content_score,
        Some(5.0),
        "publish keeps each criterion's standard rule: 4 × 1.25 on Canvas's scale"
    );
}

#[tokio::test]
async fn publishing_one_student_leaves_everyone_else_alone() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    // A graded student missing from the Canvas roster (11) is skipped, and
    // 12 carries a late deduction; neither may show up in a one-student
    // report.
    let store = &service.pipeline().store;
    store
        .upsert_students(
            1,
            &[Student {
                id: 12,
                name: "Grace Hopper".into(),
                sortable_name: "Hopper, Grace".into(),
                alias: None,
            }],
        )
        .unwrap();
    store
        .upsert_submissions(
            2,
            &[
                Submission {
                    student_id: 11,
                    submitted_at: Some("2026-11-01T00:00:00Z".into()),
                    ..Submission::default()
                },
                Submission {
                    student_id: 12,
                    missing: true,
                    ..Submission::default()
                },
            ],
        )
        .unwrap();
    let raw = dir.path().join("courses/1/2/raw/11");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(raw.join("lab.py"), "print('ok')").unwrap();
    let job = service
        .start_run(
            KEY,
            vec![StageName::Convert, StageName::Grade],
            RunOptions {
                force: true,
                student: Some(11),
                ..RunOptions::default()
            },
        )
        .unwrap();
    assert_eq!(wait(&service, job.job_id).await.state, JobState::Finished);
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 5, "rubric_settings": {"id": 9}
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": null},
            {"user_id": 12, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null,
             "points_deducted": 1.0}
        ])))
        .up_to_n_times(3)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {
                "_q": {"points": 3.0, "comments": "Nice."},
                "_s": {"points": 2.0, "comments": "Clear names."}
             }},
            {"user_id": 11, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": null},
            {"user_id": 12, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&canvas)
        .await;

    let report = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp)
        .unwrap()
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                student: Some(10),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report.grades.len(), 1);
    assert_eq!(
        report.mark_missing,
        Vec::<String>::new(),
        "another student is not marked"
    );
    assert_eq!(
        report.skipped,
        Vec::<(String, String)>::new(),
        "another student's skip reason is not reported"
    );
    assert_eq!(
        report.late_deductions,
        Vec::<String>::new(),
        "another student's late deduction is not reported"
    );
    let outcome = report.outcome.unwrap();
    assert_eq!((outcome.posted, outcome.marked_missing), (1, 0));
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
    let puts: Vec<_> = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PUT")
        .map(|r| r.url.path().to_owned())
        .collect();
    assert_eq!(puts, ["/api/v1/courses/1/assignments/2/submissions/10"]);
}

#[tokio::test]
async fn publishing_an_unknown_student_is_an_error_even_for_a_verify() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z"}
        ])))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();

    for options in [
        PublishOptions {
            student: Some(99),
            ..PublishOptions::default()
        },
        PublishOptions {
            student: Some(99),
            verify_only: true,
            ..PublishOptions::default()
        },
    ] {
        let err = publisher.publish_grades(KEY, options).await.unwrap_err();
        assert!(
            err.to_string().contains("student 99 has no planned grade"),
            "{err}"
        );
    }
}

#[tokio::test]
async fn publishing_a_missing_student_posts_no_grade() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": null}
        ])))
        .up_to_n_times(2)
        .mount(&canvas)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v1/courses/1/rubrics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "rubric": {"id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]}
        })))
        .expect(0)
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/v1/courses/1/assignments/2/submissions/11"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&canvas)
        .await;
    // Read-back after marking.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z"},
            {"user_id": 11, "submitted_at": null, "cached_due_date": "2020-01-01T00:00:00Z", "late_policy_status": "missing"}
        ])))
        .mount(&canvas)
        .await;

    let report = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp)
        .unwrap()
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                student: Some(11),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    assert!(
        report.grades.is_empty(),
        "a missing-only filter posts no grade"
    );
    assert_eq!(report.mark_missing, ["Alan Turing"]);
    let outcome = report.outcome.unwrap();
    assert_eq!((outcome.posted, outcome.marked_missing), (0, 1));
    assert!(
        !outcome.created_rubric,
        "marking missing rows must not create a rubric"
    );
    assert_eq!(outcome.rubric_id, None);
}

#[tokio::test]
async fn publishing_a_student_with_nothing_to_post_sends_nothing() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 5}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "excused": true,
             "workflow_state": "graded"}
        ])))
        .mount(&canvas)
        .await;
    // No rubric is created and nothing is sent.
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;

    let report = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp)
        .unwrap()
        .send_reviewed(
            KEY,
            PublishOptions {
                confirm: true,
                student: Some(10),
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap();
    drop((writes, creates));
    assert!(report.grades.is_empty());
    assert_eq!(report.mark_missing, Vec::<String>::new());
    let outcome = report.outcome.unwrap();
    assert_eq!((outcome.posted, outcome.marked_missing), (0, 0));
    assert!(
        !outcome.verified,
        "an empty plan never reads Canvas back, so it cannot claim verified"
    );
    assert_eq!(outcome.posted_ids, Vec::<u64>::new());
    assert!(!outcome.created_rubric);
    assert!(!dir.path().join("courses/1/2/canvas/publish.json").exists());
}

#[tokio::test]
async fn a_manifest_for_another_rubric_or_broken_json_refuses_before_sending() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 5, "rubric_settings": {"id": 9}
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/9"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 9, "data": [
                {"id": "_q", "description": "Q1", "points": 3.0},
                {"id": "_s", "description": "Style", "points": 2.0}
            ]
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "workflow_state": "graded",
             "rubric_assessment": {"_q": {"points": 3.0}, "_s": {"points": 2.0}}}
        ])))
        .mount(&canvas)
        .await;
    let manifest = dir.path().join("courses/1/2/canvas/publish.json");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, r#"{"rubric_id": 99}"#).unwrap();
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();
    let dry = publisher
        .publish_grades(KEY, PublishOptions::default())
        .await
        .unwrap();
    assert!(
        dry.blockers.len() == 1 && dry.blockers[0].contains("records rubric 99"),
        "the dry run already says the send will be refused: {:?}",
        dry.blockers
    );
    let err = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    drop((writes, creates));
    assert!(
        err.contains("carries rubric 9") && err.contains("records rubric 99"),
        "{err}"
    );

    // A corrupt manifest is an error, not silently ignored.
    std::fs::write(&manifest, "not a manifest").unwrap();
    let err = publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                ..PublishOptions::default()
            },
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a valid publish manifest"), "{err}");
}

#[tokio::test]
async fn settings_are_read_and_changed_at_every_level() {
    let (dir, _llm, service) = fixture().await;
    let course = SettingsLevel::Course { course_id: 1 };
    let lab = SettingsLevel::Assignment {
        course_id: 1,
        assignment_id: 2,
    };
    service
        .set_setting(course, "plagiarism.display_threshold", Some(&json!(0.6)))
        .unwrap();
    let here = service
        .set_setting(
            SettingsLevel::Workspace,
            "publish.labels",
            Some(&json!("coding")),
        )
        .unwrap();
    assert!(here.set_here.contains(&"publish.labels".to_owned()));
    let view = service.settings_at(lab).unwrap();
    assert_eq!(view.effective["plagiarism"]["display_threshold"], 0.6);
    assert_eq!(view.effective["publish"]["labels"], "coding");
    assert!(
        !view
            .set_here
            .contains(&"plagiarism.display_threshold".to_owned()),
        "inherited from the course"
    );

    let course_file = dir.path().join("courses/1/course.toml");
    let before = std::fs::read_to_string(&course_file).unwrap();
    for (field, value, why) in [
        ("plagiarism.display_threshold", json!(3), "between 0 and 1"),
        ("publish.labels", json!("fancy"), "fancy"),
        ("grading.rubric", json!("nope"), "no Rubric named 'nope'"),
        ("nonsense.key", json!(1), "not a setting"),
    ] {
        let err = service
            .set_setting(course, field, Some(&value))
            .unwrap_err()
            .to_string();
        assert!(err.contains(why), "{field}: {err}");
    }
    assert_eq!(
        std::fs::read_to_string(&course_file).unwrap(),
        before,
        "refused values leave the file alone"
    );
    let reset = service
        .set_setting(course, "plagiarism.display_threshold", None)
        .unwrap();
    assert_eq!(reset.effective["plagiarism"]["display_threshold"], 0.8);
}

#[tokio::test]
async fn models_are_added_from_a_preset_or_an_address() {
    let (_dir, _llm, service) = fixture().await;
    let added = service
        .add_model(&tata_service::NewModel {
            name: "ds".into(),
            preset: Some("deepseek".into()),
            model: "deepseek-chat".into(),
            key_env: Some("DS_KEY".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(added.base_url, "https://api.deepseek.com");
    assert_eq!(added.key.as_deref(), Some("${DS_KEY}"));
    let err = service
        .add_model(&tata_service::NewModel {
            name: "nowhere".into(),
            model: "m".into(),
            ..Default::default()
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("preset or a base URL"), "{err}");
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                provider: Some("mock".into()),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let err = service.delete_provider("mock").unwrap_err().to_string();
    assert!(err.contains("still used"), "a model in use stays: {err}");
}

/// Re-adding a model (to change its id or mode) must not leave a keyed
/// server without its key.
#[tokio::test]
async fn replacing_a_model_keeps_its_key_unless_the_server_moves() {
    let (dir, _llm, service) = fixture().await;
    let file = dir.path().join("library/providers/local.toml");
    std::fs::write(
        &file,
        "base_url = 'http://localhost:8080/v1'\nmodel = 'old'\nmode = 'json'\n\
         api_key = 'local-secret'\ntemperature = 0.0\n",
    )
    .unwrap();
    let readd = |base_url: &str, key_env: Option<&str>| tata_service::NewModel {
        name: "local".into(),
        base_url: Some(base_url.into()),
        model: "new".into(),
        mode: Some("tool_call".into()),
        key_env: key_env.map(Into::into),
        ..Default::default()
    };
    let added = service
        .add_model(&readd("http://localhost:8080/v1", None))
        .unwrap();
    assert_eq!(added.key.as_deref(), Some("in the model's file"));
    let saved = service.pipeline().workspace.provider("local").unwrap();
    assert_eq!(
        (
            saved.model.as_str(),
            saved.api_key.as_deref(),
            saved.temperature
        ),
        ("new", Some("local-secret"), Some(0.0)),
        "the key and temperature already in the file are kept"
    );

    // A new path on the same server keeps a `${VAR}` reference too.
    service
        .add_model(&readd("http://localhost:8080/v1", Some("LOCAL_KEY")))
        .unwrap();
    let added = service
        .add_model(&readd("http://localhost:8080/openai/v1", None))
        .unwrap();
    assert_eq!(added.key.as_deref(), Some("${LOCAL_KEY}"));

    // Another server: the key is not sent there.
    let added = service
        .add_model(&readd("https://elsewhere.example/v1", None))
        .unwrap();
    assert_eq!(added.key, None);
    assert_eq!(
        service
            .pipeline()
            .workspace
            .provider("local")
            .unwrap()
            .api_key,
        None
    );
    assert!(tata_service::same_server(
        "http://LOCALHOST:8080/v1",
        "http://localhost:8080/v2"
    ));
    assert!(!tata_service::same_server(
        "http://localhost:8080/v1",
        "http://localhost:8081/v1"
    ));
}

/// Picking assignments out of a long course list by module or title.
#[tokio::test]
async fn canvas_assignments_can_be_found_by_module_or_title() {
    use tata_service::AssignmentFilter;
    use wiremock::matchers::method;

    let (dir, _llm, _) = fixture().await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 21, "name": "Lab 15: Trees"},
            {"id": 22, "name": "Quiz 15"},
            {"id": 23, "name": "Lab 16: Graphs"},
            {"id": 24, "name": "Project"}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/modules"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 501, "name": "Module 1 — Basics"},
            {"id": 515, "name": "Module 15"},
            {"id": 516, "name": "Module 16"}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/modules/501/items"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"type": "Assignment", "content_id": 24}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/modules/515/items"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"type": "Page", "content_id": 21},
            {"type": "Assignment", "content_id": 21},
            {"type": "Quiz", "content_id": 23},
            {"type": "Assignment", "content_id": 22}
        ])))
        .mount(&canvas)
        .await;
    let service = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let find = |module: Option<&str>, search: Option<&str>| {
        let filter = AssignmentFilter {
            module: module.map(Into::into),
            search: search.map(Into::into),
        };
        let service = service.clone();
        async move {
            service
                .find_canvas_assignments(1, &filter)
                .await
                .map(|list| list.into_iter().map(|a| a.id).collect::<Vec<_>>())
                .map_err(|e| e.to_string())
        }
    };
    assert_eq!(find(None, Some("lab")).await.unwrap(), [21, 23]);
    assert_eq!(
        find(Some("module 15"), None).await.unwrap(),
        [21, 22],
        "only Assignment items; a Quiz item's id is not an assignment id"
    );
    assert_eq!(find(Some("515"), Some("LAB")).await.unwrap(), [21]);
    let err = find(Some("Module"), None).await.unwrap_err();
    assert!(
        err.contains("Module 15 (515)") && err.contains("Module 16 (516)"),
        "{err}"
    );
    assert_eq!(
        find(Some("Module 1"), None).await.unwrap(),
        [24],
        "whole words: Module 1 is not Module 15 or 16"
    );
    let err = find(Some("Module 99"), None).await.unwrap_err();
    assert!(err.contains("no module"), "{err}");
}

/// Canvas with a rubric attached to assignment 2: one criterion with a
/// description, one without.
async fn canvas_with_rubric(dir: &std::path::Path) -> MockServer {
    use wiremock::matchers::method;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 10,
            "description": "<p>Load data.csv and plot the yearly trend.</p>",
            "rubric_settings": {"id": 77, "title": "Lab: rubric!", "points_possible": 10},
            "rubric": [
                {"id": "_a", "description": "Loads data", "points": 6,
                 "long_description": "Reads data.csv with pandas.",
                 "ratings": [
                    {"id": "r1", "description": "Full marks", "points": 6},
                    {"id": "r2", "description": "Partly", "points": 3},
                    {"id": "r3", "description": "No marks", "points": 0}]},
                {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
                 "ratings": [
                    {"id": "r4", "description": "Clear plot", "points": 4},
                    {"id": "r5", "description": "No plot", "points": 0}]}
            ]
        })))
        .mount(&canvas)
        .await;
    canvas
}

#[tokio::test]
async fn a_canvas_rubric_is_offered_imported_with_notes_and_linked() {
    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let model = MockServer::start().await;
    let notes = json!({"criteria": [{
        "name": "Plots", "desc": "A line plot of the yearly mean.",
        "levels": [{"label": "Clear plot", "guidance": "Trend visible, axes labelled."},
                   {"label": "No plot", "guidance": "Nothing plotted."}]
    }]});
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "x", "object": "chat.completion", "created": 0, "model": "m",
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": notes.to_string()}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        })))
        .mount(&model)
        .await;
    std::fs::write(
        dir.path().join("library/providers/notes.toml"),
        format!(
            "base_url = '{}/v1'\nmodel = 'm'\nmode = 'json'\n",
            model.uri()
        ),
    )
    .unwrap();
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.set_grading_setup(
        KEY,
        &SettingsPatch {
            provider: Some("notes".into()),
            ..SettingsPatch::default()
        },
    )
    .unwrap();

    let offer = ta.refresh_canvas_rubric(KEY).await.unwrap().unwrap();
    assert_eq!(offer.suggestion, RubricSuggestion::Import);
    assert_eq!(offer.without_notes, ["Plots"]);
    assert_eq!(
        ta.grading_setup(KEY).unwrap().canvas_rubric.unwrap().id,
        77,
        "remembered without reading Canvas again"
    );

    let done = ta
        .import_canvas_rubric(KEY, &ImportRubricOptions::default())
        .await
        .unwrap();
    assert_eq!(done.saved_as, "Lab rubric");
    assert_eq!(done.filled, ["Plots"]);
    assert_eq!(done.without_notes, Vec::<String>::new());
    let rubric = ta.rubric("Lab rubric").unwrap();
    assert_eq!(
        rubric.criteria[1].description,
        "A line plot of the yearly mean."
    );
    assert_eq!(
        rubric.criteria[0].levels,
        [
            ("Full marks".to_owned(), 6.0),
            ("Partly".to_owned(), 3.0),
            ("No marks".to_owned(), 0.0)
        ]
    );
    assert!(rubric.toml.contains("Trend visible"));
    let setup = ta.grading_setup(KEY).unwrap();
    assert_eq!(setup.rubric.as_deref(), Some("Lab rubric"));
    assert_eq!(
        setup.canvas_rubric.unwrap().suggestion,
        RubricSuggestion::None,
        "linked now"
    );
    let link = ta.rubric_link(KEY).unwrap().unwrap();
    assert_eq!(
        (link.rubric_id, link.criteria[1].canvas_id.as_str()),
        (77, "_b")
    );

    // Importing what is already linked updates it and keeps the notes.
    let again = ta
        .import_canvas_rubric(
            KEY,
            &ImportRubricOptions {
                no_fill: true,
                ..ImportRubricOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(again.saved_as, "Lab rubric");
    assert_eq!(again.without_notes, Vec::<String>::new());
    assert!(
        ta.rubric("Lab rubric")
            .unwrap()
            .toml
            .contains("Trend visible")
    );
    // Canvas still has the rubric as imported, so both syncs and the push's
    // first read see it (the push then reads back what Canvas saved).
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 77, "title": "Lab: rubric!", "data": [
            {"id": "_a", "description": "Loads data", "points": 6, "long_description": "Reads data.csv with pandas.",
             "ratings": [{"id": "r1", "description": "Full marks", "points": 6},
                         {"id": "r2", "description": "Partly", "points": 3},
                         {"id": "r3", "description": "No marks", "points": 0}]},
            {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
             "ratings": [{"id": "r4", "description": "Clear plot", "points": 4},
                         {"id": "r5", "description": "No plot", "points": 0}]}
        ]})))
        .up_to_n_times(3)
        .expect(3)
        .mount(&canvas)
        .await;
    assert_eq!(ta.rubric_sync(KEY).await.unwrap().state, SyncState::InSync);

    // A level renamed here is wording: pushed in place, without the notes.
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("label = \"Clear plot\"", "label = \"Clear chart\""),
    )
    .unwrap();
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::LocalChanged, "{status:?}");
    assert!(!status.local_changes[0].structural);
    // The readback after the push sees what Canvas saved.
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 77, "title": "Lab: rubric!", "data": [
            {"id": "_a", "description": "Loads data", "points": 6, "long_description": "Reads data.csv with pandas.",
             "ratings": [{"id": "r1", "description": "Full marks", "points": 6},
                         {"id": "r2", "description": "Partly", "points": 3},
                         {"id": "r3", "description": "No marks", "points": 0}]},
            {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
             "ratings": [{"id": "r4", "description": "Clear chart", "points": 4},
                         {"id": "r5", "description": "No plot", "points": 0}]}
        ]})))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("PUT"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": {"id": 77, "title": "Lab: rubric!", "data": [
            {"id": "_a", "description": "Loads data", "points": 6, "long_description": "Reads data.csv with pandas.",
             "ratings": [{"id": "r1", "description": "Full marks", "points": 6},
                         {"id": "r2", "description": "Partly", "points": 3},
                         {"id": "r3", "description": "No marks", "points": 0}]},
            {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
             "ratings": [{"id": "r4", "description": "Clear chart", "points": 4},
                         {"id": "r5", "description": "No plot", "points": 0}]}
        ]}})))
        .expect(1)
        .mount(&canvas)
        .await;
    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(!pushed.created, "edited in place");
    let put = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.method.as_str() == "PUT")
        .unwrap();
    let form = String::from_utf8_lossy(&put.body).into_owned();
    assert!(form.contains("Clear+chart"), "{form}");
    assert!(
        form.contains("Reads+data.csv+with+pandas"),
        "Canvas's own text is resent: {form}"
    );
    assert!(!form.contains("yearly+mean"), "notes stay private: {form}");
    assert!(
        form.contains("skip_updating_points_possible%5D=true"),
        "{form}"
    );
    assert!(form.contains("%5Bid%5D=r4"), "ids kept: {form}");
}

#[tokio::test]
async fn a_renamed_criterion_is_pushed_in_place() {
    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();

    // A criterion renamed here keeps its Canvas id: wording, not structure.
    let old = json!({"id": 77, "title": "Lab: rubric!", "data": [
        {"id": "_a", "description": "Loads data", "points": 6, "long_description": "Reads data.csv with pandas.",
         "ratings": [{"id": "r1", "description": "Full marks", "points": 6},
                     {"id": "r2", "description": "Partly", "points": 3},
                     {"id": "r3", "description": "No marks", "points": 0}]},
        {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
         "ratings": [{"id": "r4", "description": "Clear plot", "points": 4},
                     {"id": "r5", "description": "No plot", "points": 0}]}
    ]});
    // Canvas still holds the old wording: the sync reads it, and so does push.
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(old))
        .up_to_n_times(2)
        .expect(2)
        .mount(&canvas)
        .await;
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("name = \"Plots\"", "name = \"Plots and stats\""),
    )
    .unwrap();
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::LocalChanged, "{status:?}");
    assert!(
        status.local_changes.iter().all(|c| !c.structural),
        "a rename is wording: {status:?}"
    );
    assert!(
        status
            .local_changes
            .iter()
            .any(|c| c.what.contains("renamed")),
        "{status:?}"
    );

    let new = json!({"id": 77, "title": "Lab: rubric!", "data": [
        {"id": "_a", "description": "Loads data", "points": 6, "long_description": "Reads data.csv with pandas.",
         "ratings": [{"id": "r1", "description": "Full marks", "points": 6},
                     {"id": "r2", "description": "Partly", "points": 3},
                     {"id": "r3", "description": "No marks", "points": 0}]},
        {"id": "_b", "description": "Plots and stats", "points": 4, "long_description": "",
         "ratings": [{"id": "r4", "description": "Clear plot", "points": 4},
                     {"id": "r5", "description": "No plot", "points": 0}]}
    ]});
    // Read back what Canvas saved after the push.
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(new.clone()))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("PUT"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": new})))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(!pushed.created, "a rename edits the rubric in place");
    let put = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.method.as_str() == "PUT")
        .unwrap();
    assert!(
        String::from_utf8_lossy(&put.body).contains("Plots+and+stats"),
        "the rename was sent"
    );
}

#[tokio::test]
async fn a_plural_rename_keeps_the_canvas_id() {
    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();

    // 'Plots' → 'Plot' shares a word once the plural ending is ignored, and
    // nothing else moved.
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(&path_, text.replace("name = \"Plots\"", "name = \"Plot\"")).unwrap();
    let mut after = attached_rubric(77);
    after["data"][1]["description"] = json!("Plot");
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(attached_rubric(77)))
        .up_to_n_times(2)
        .expect(2)
        .mount(&canvas)
        .await;
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::LocalChanged, "{status:?}");
    assert!(
        status.local_changes.iter().all(|c| !c.structural),
        "a plural is wording: {status:?}"
    );

    // Read back what Canvas saved after the push.
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(after.clone()))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("PUT"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": after})))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(!pushed.created, "a rename edits the rubric in place");
    let requests = canvas.received_requests().await.unwrap();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .count(),
        1,
        "edited in place"
    );
    assert!(
        requests.iter().all(|r| r.method.as_str() != "POST"),
        "nothing new is created"
    );
}

#[tokio::test]
async fn a_rewritten_description_invalidates_a_positional_rename() {
    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();
    ta.set_setting(
        SettingsLevel::Workspace,
        "publish.sync_descriptions",
        Some(&json!(true)),
    )
    .unwrap();

    // The name still shares a word and the rating grid is unchanged, but the
    // description is rewritten and, with descriptions shared, it reaches
    // Canvas: that is a new criterion, not a rename.
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("name = \"Plots\"", "name = \"Plots and stats\"")
            .replace("desc = \"\"", "desc = \"A line plot of the yearly mean.\""),
    )
    .unwrap();
    let mut after = attached_rubric(88);
    after["data"][1]["description"] = json!("Plots and stats");
    after["data"][1]["long_description"] = json!("A line plot of the yearly mean.");
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(attached_rubric(77)))
        .up_to_n_times(2)
        .expect(2)
        .mount(&canvas)
        .await;
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert!(status.shares_descriptions, "{status:?}");
    assert!(
        status.local_changes.iter().any(|c| c.structural),
        "a rewritten description is a new criterion: {status:?}"
    );

    Mock::given(wiremock::matchers::method("POST"))
        .and(path("/api/v1/courses/1/rubrics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": after})))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(wiremock::matchers::method("GET"))
        .and(path("/api/v1/courses/1/rubrics/88"))
        .respond_with(ResponseTemplate::new(200).set_body_json(after.clone()))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(
        pushed.created,
        "a new criterion creates a rubric: {pushed:?}"
    );
    assert_eq!(pushed.canvas_rubric, 88);
    let requests = canvas.received_requests().await.unwrap();
    assert!(
        requests.iter().all(|r| r.method.as_str() != "PUT"),
        "the old criterion keeps its assessments"
    );
}

#[tokio::test]
async fn a_rename_after_a_default_import_keeps_the_canvas_id() {
    use wiremock::matchers::method;

    let (dir, llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    // The default import lets the model write notes into Canvas's empty
    // description; with share off those notes never go to Canvas.
    let notes = json!({"criteria": [{
        "name": "Plots", "desc": "A line plot of the yearly mean.",
        "levels": [{"label": "Clear plot", "guidance": "Trend visible, axes labelled."},
                   {"label": "No plot", "guidance": "Nothing plotted."}]
    }]});
    Mock::given(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "x", "object": "chat.completion", "created": 0, "model": "m",
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": notes.to_string()}}],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        })))
        .with_priority(1)
        .mount(&llm)
        .await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.set_grading_setup(
        KEY,
        &SettingsPatch {
            provider: Some("mock".into()),
            ..SettingsPatch::default()
        },
    )
    .unwrap();
    let done = ta
        .import_canvas_rubric(KEY, &ImportRubricOptions::default())
        .await
        .unwrap();
    assert_eq!(done.filled, ["Plots"], "the model wrote the note: {done:?}");

    // Canvas still holds the imported rubric: the sync reads it, and so does
    // the push before renaming in place.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(attached_rubric(77)))
        .up_to_n_times(2)
        .expect(2)
        .mount(&canvas)
        .await;
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("name = \"Plots\"", "name = \"Plots and stats\""),
    )
    .unwrap();
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::LocalChanged, "{status:?}");
    assert!(
        status.local_changes.iter().all(|c| !c.structural),
        "the local note differs from Canvas's empty description, yet a rename is wording: {status:?}"
    );

    let mut renamed = attached_rubric(77);
    renamed["data"][1]["description"] = json!("Plots and stats");
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(renamed.clone()))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": renamed})))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(!pushed.created, "edited in place: {pushed:?}");
    assert_eq!(pushed.canvas_rubric, 77);
}

#[tokio::test]
async fn sync_reports_a_deleted_canvas_rubric_as_not_linked() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();

    // Canvas deleted rubric 77 while the assignment still names it in
    // rubric_settings: only the rubric GET can tell, and it 404s.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&canvas)
        .await;
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::NotLinked, "{status:?}");
    assert_eq!(status.canvas_rubric, None);
}

/// The rubric `canvas_with_rubric` attaches, at another id.
#[tokio::test]
async fn a_pull_carries_renamed_criteria_to_other_assignments_links() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let _first = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let imported = ta
        .import_canvas_rubric(
            KEY,
            &ImportRubricOptions {
                no_fill: true,
                ..ImportRubricOptions::default()
            },
        )
        .await
        .unwrap();
    // A second assignment grades with the same rubric and shares the link.
    let ws = Workspace::open(dir.path()).unwrap();
    let course = ws.course(1).unwrap();
    let other = ws.add_assignment(&course, 3, "Lab 2").unwrap();
    let other_key = AssignmentKey {
        course_id: 1,
        assignment_id: 3,
    };
    ta.set_grading_setup(
        other_key,
        &SettingsPatch {
            rubric: Some(imported.saved_as.clone()),
            ..SettingsPatch::default()
        },
    )
    .unwrap();
    std::fs::create_dir_all(other.dir.join("canvas")).unwrap();
    std::fs::copy(
        dir.path().join("courses/1/2/canvas/rubric-link.json"),
        other.dir.join("canvas/rubric-link.json"),
    )
    .unwrap();

    // Canvas renames "Plots"; its id stays _b.
    let mut renamed = attached_rubric(77);
    renamed["data"][1]["description"] = json!("Plots the trend");
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "muted": true, "points_possible": 10,
            "rubric_settings": {"id": 77, "title": "Lab: rubric!", "points_possible": 10},
            "rubric": renamed["data"].clone()
        })))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(renamed.clone()))
        .mount(&canvas)
        .await;

    let pulled = ta.pull_canvas_rubric(KEY, true).await.unwrap();
    assert!(
        pulled.notes.iter().any(|n| n.contains("Lab 2")),
        "the other assignment is named: {:?}",
        pulled.notes
    );
    let link = ta.rubric_link(other_key).unwrap().unwrap();
    let slugs: Vec<(&str, &str)> = link
        .criteria
        .iter()
        .map(|c| (c.slug.as_str(), c.canvas_id.as_str()))
        .collect();
    assert_eq!(
        slugs,
        [("loads_data", "_a"), ("plots_the_trend", "_b")],
        "the other link follows the rename"
    );
}

fn attached_rubric(id: u64) -> serde_json::Value {
    json!({"id": id, "title": "Lab: rubric!", "data": [
        {"id": "_a", "description": "Loads data", "points": 6,
         "long_description": "Reads data.csv with pandas.",
         "ratings": [
            {"id": "r1", "description": "Full marks", "points": 6},
            {"id": "r2", "description": "Partly", "points": 3},
            {"id": "r3", "description": "No marks", "points": 0}]},
        {"id": "_b", "description": "Plots", "points": 4, "long_description": "",
         "ratings": [
            {"id": "r4", "description": "Clear plot", "points": 4},
            {"id": "r5", "description": "No plot", "points": 0}]}
    ]})
}

#[tokio::test]
async fn a_replaced_criterion_makes_a_new_rubric_instead_of_renaming() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();

    // The second criterion is replaced by a different one with the same count
    // and exactly the same rating labels and points: it still must not inherit
    // the old criterion's Canvas id (and its assessments).
    std::fs::write(
        dir.path().join("library/rubrics/Lab rubric.toml"),
        "[[criterion]]\nname='Loads data'\ndesc='Reads data.csv with pandas.'\n\
         rating='levels'\npts=6.0\n\
         [[criterion.level]]\nlabel='No marks'\npoints=0.0\n\
         [[criterion.level]]\nlabel='Partly'\npoints=3.0\n\
         [[criterion.level]]\nlabel='Full marks'\npoints=6.0\n\
         [[criterion]]\nname='Error handling'\ndesc='Handles bad input.'\n\
         rating='levels'\npts=4.0\n\
         [[criterion.level]]\nlabel='No plot'\npoints=0.0\n\
         [[criterion.level]]\nlabel='Clear plot'\npoints=4.0\n",
    )
    .unwrap();

    // The old rubric is still on Canvas: the sync reads it, and so does push.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(attached_rubric(77)))
        .expect(2)
        .mount(&canvas)
        .await;
    let status = ta.rubric_sync(KEY).await.unwrap();
    assert_eq!(status.state, SyncState::LocalChanged, "{status:?}");
    assert!(
        status.local_changes.iter().any(|c| c.structural),
        "a swap changes scores: {status:?}"
    );
    assert!(
        status.local_changes.iter().any(|c| c.what == "removed"),
        "the old criterion is removed: {status:?}"
    );

    let new = json!({"id": 88, "title": "Lab: rubric!", "data": [
        {"id": "_x", "description": "Loads data", "points": 6,
         "ratings": [
            {"id": "x1", "description": "Full marks", "points": 6},
            {"id": "x2", "description": "Partly", "points": 3},
            {"id": "x3", "description": "No marks", "points": 0}]},
        {"id": "_y", "description": "Error handling", "points": 4,
         "ratings": [
            {"id": "y1", "description": "Clear plot", "points": 4},
            {"id": "y2", "description": "No plot", "points": 0}]}
    ]});
    Mock::given(method("POST"))
        .and(path("/api/v1/courses/1/rubrics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": new})))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/88"))
        .respond_with(ResponseTemplate::new(200).set_body_json(new.clone()))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(pushed.created, "a swap creates a rubric: {pushed:?}");
    assert_eq!(pushed.canvas_rubric, 88);
    assert!(
        !pushed.changes.iter().any(|c| c.what.contains("renamed")),
        "the old rubric is not edited in place: {pushed:?}"
    );
    let requests = canvas.received_requests().await.unwrap();
    assert!(requests.iter().any(|r| r.method.as_str() == "POST"));
    assert!(
        requests.iter().all(|r| r.method.as_str() != "PUT"),
        "nothing is edited in place"
    );
}

#[tokio::test]
async fn a_rubric_deleted_on_canvas_is_pushed_again() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();

    // Canvas no longer has rubric 77: a push must make a new one, not fail.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&canvas)
        .await;
    let restored = attached_rubric(88);
    Mock::given(method("POST"))
        .and(path("/api/v1/courses/1/rubrics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rubric": restored})))
        .expect(1)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/88"))
        .respond_with(ResponseTemplate::new(200).set_body_json(restored))
        .expect(1)
        .mount(&canvas)
        .await;

    let pushed = ta.push_rubric(KEY, true).await.unwrap();
    assert!(pushed.created, "the local rubric is made again: {pushed:?}");
    assert_eq!(pushed.canvas_rubric, 88);
    assert_eq!(
        ta.rubric_link(KEY).unwrap().unwrap().rubric_id,
        88,
        "the link follows the new rubric"
    );
}

#[tokio::test]
async fn a_dry_run_push_sends_nothing_and_reports_changes() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("name = \"Plots\"", "name = \"Plots and stats\""),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(200).set_body_json(attached_rubric(77)))
        .mount(&canvas)
        .await;
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;

    let link_file = dir.path().join("courses/1/2/canvas/rubric-link.json");
    let before = std::fs::read(&link_file).unwrap();
    let dry = ta.push_rubric(KEY, false).await.unwrap();
    drop((writes, creates));
    assert!(!dry.created);
    assert!(!dry.changes.is_empty(), "the rename is reported: {dry:?}");
    assert!(
        dry.notes.iter().any(|n| n.contains("takes the place of")),
        "the pairing is visible before confirming: {dry:?}"
    );
    assert_eq!(
        std::fs::read(&link_file).unwrap(),
        before,
        "a dry run must not touch the stored link"
    );
}

#[tokio::test]
async fn a_canvas_failure_while_reading_the_rubric_creates_nothing() {
    use wiremock::matchers::method;

    let (dir, _llm, _service) = fixture().await;
    let canvas = canvas_with_rubric(dir.path()).await;
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    ta.import_canvas_rubric(
        KEY,
        &ImportRubricOptions {
            no_fill: true,
            ..ImportRubricOptions::default()
        },
    )
    .await
    .unwrap();
    let path_ = dir.path().join("library/rubrics/Lab rubric.toml");
    let text = std::fs::read_to_string(&path_).unwrap();
    std::fs::write(
        &path_,
        text.replace("name = \"Plots\"", "name = \"Plots and stats\""),
    )
    .unwrap();
    // Canvas cannot say what the rubric holds: a push must stop, not create.
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/rubrics/77"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&canvas)
        .await;
    let creates = Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;
    let writes = Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount_as_scoped(&canvas)
        .await;

    let err = ta.push_rubric(KEY, true).await.unwrap_err().to_string();
    drop((creates, writes));
    assert!(err.contains("500"), "{err}");
}

#[tokio::test]
async fn a_matching_local_rubric_is_linked_instead_of_imported() {
    let (dir, _llm, service) = fixture().await;
    let _canvas = canvas_with_rubric(dir.path()).await;
    std::fs::write(
        dir.path().join("library/rubrics/same.toml"),
        "[[criterion]]\nname='Loads data'\ndesc='d'\nrating='ternary'\npts=6\n\
         [[criterion]]\nname='Plots'\ndesc='d'\nrating='binary'\npts=4\n",
    )
    .unwrap();
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("same".into()),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let ta = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let offer = ta.refresh_canvas_rubric(KEY).await.unwrap().unwrap();
    assert_eq!(offer.suggestion, RubricSuggestion::Link);
    let linked = ta.link_canvas_rubric(KEY).await.unwrap();
    assert_eq!(
        (linked.suggestion, linked.linked_to.as_deref()),
        (RubricSuggestion::None, Some("same"))
    );
}

#[tokio::test]
async fn renames_stay_local_and_survive_reimport() {
    let (dir, _server, service) = fixture().await;
    service.rename_course(1, "  Intro to Programming ").unwrap();
    service.rename_assignment(KEY, "Lab 1: Loops").unwrap();
    assert!(service.rename_assignment(KEY, "  ").is_err());
    let ws = Workspace::open(dir.path()).unwrap();
    let course = ws.course(1).unwrap();
    assert_eq!(course.name, "Intro to Programming");
    // Importing again keeps the local names.
    let again = ws.add_assignment(&course, 2, "Lab").unwrap();
    assert_eq!(again.name, "Lab 1: Loops");
}

#[tokio::test]
async fn library_items_rename_with_their_users_and_delete_only_when_unused() {
    let (_dir, _server, service) = fixture().await;
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("lab".into()),
                ..Default::default()
            },
        )
        .unwrap();
    service
        .rename_library_item(LibraryKind::Rubric, "lab", "lab v2")
        .unwrap();
    assert_eq!(
        service.grading_setup(KEY).unwrap().rubric.as_deref(),
        Some("lab v2")
    );
    let err = service
        .delete_library_item(LibraryKind::Rubric, "lab v2")
        .unwrap_err()
        .to_string();
    assert!(err.contains("still used by: Lab"), "{err}");
    assert!(
        service
            .rename_library_item(LibraryKind::Rubric, "lab v2", "../x")
            .is_err()
    );

    // The workspace's prompt list follows a renamed prompt.
    service
        .rename_library_item(LibraryKind::Prompt, "system", "house style")
        .unwrap();
    assert_eq!(service.grading_setup(KEY).unwrap().prompts, ["house style"]);
    service
        .delete_library_item(LibraryKind::Prompt, "exam")
        .unwrap();
    assert!(
        !service
            .pipeline()
            .workspace
            .library_names(LibraryKind::Prompt)
            .unwrap()
            .contains(&"exam".to_owned())
    );
}

/// Canvas as the status writer sees it: one read before the PUT, one after.
async fn status_canvas() -> (tempfile::TempDir, MockServer) {
    status_canvas_then(json!([{
        "user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "late": true,
        "late_policy_status": "late", "seconds_late": 86_400, "points_deducted": 1.0
    }]))
    .await
}

/// Like [`status_canvas`], with the submission row Canvas reports after the
/// PUT given by the caller.
async fn status_canvas_then(after: serde_json::Value) -> (tempfile::TempDir, MockServer) {
    use wiremock::matchers::{body_json, method};

    let dir = tempfile::tempdir().unwrap();
    Workspace::init(dir.path()).unwrap();
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    let course = Workspace::open(dir.path())
        .unwrap()
        .add_course(1, "Course")
        .unwrap();
    Workspace::open(dir.path())
        .unwrap()
        .add_assignment(&course, 2, "Lab")
        .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(
                json!({"id": 2, "name": "Lab", "muted": true, "points_possible": 10}),
            ),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
            "user_id": 10, "submitted_at": "2026-11-01T00:00:00Z",
            "late_policy_status": null, "seconds_late": 0, "points_deducted": 0.0
        }])))
        .up_to_n_times(1)
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(after))
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/v1/courses/1/assignments/2/submissions/10"))
        .and(body_json(json!({
            "submission": {"late_policy_status": "late", "seconds_late_override": 86_400}
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"user_id": 10})))
        .mount(&canvas)
        .await;
    (dir, canvas)
}

#[tokio::test]
async fn a_status_batch_previews_then_sends_and_refuses_unknown_students() {
    let (dir, canvas) = status_canvas().await;
    let writer = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();
    let late = StatusRequest {
        student_id: 10,
        status: "late".into(),
        days: Some(1.0),
    };
    let stranger = StatusRequest {
        student_id: 99,
        status: "excused".into(),
        days: None,
    };
    let err = writer
        .set_submission_statuses(KEY, &[late.clone(), stranger], true)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("student 99") && err.contains("nothing was sent"),
        "{err}"
    );
    let preview = writer
        .set_submission_statuses(KEY, std::slice::from_ref(&late), false)
        .await
        .unwrap();
    assert!(preview.dry_run && preview.changes.is_empty());
    assert_eq!(preview.previews[0].before.status, "late", "Canvas now");
    let puts = |requests: Vec<wiremock::Request>| {
        requests
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .count()
    };
    assert_eq!(puts(canvas.received_requests().await.unwrap()), 0);
    let sent = writer
        .set_submission_statuses(KEY, &[late], true)
        .await
        .unwrap();
    assert_eq!(sent.changes.len(), 1);
    assert_eq!(puts(canvas.received_requests().await.unwrap()), 1);
}

#[tokio::test]
async fn a_status_write_is_verified_and_logged_line_by_line() {
    let (dir, _canvas) = status_canvas().await;
    let writer = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();

    let change = writer
        .set_submission_status(KEY, 10, "late", Some(1.0))
        .await
        .unwrap();
    assert_eq!(change.before.status, "none");
    assert_eq!(change.after.status, "late");
    assert_eq!(change.after.seconds_late, 86_400);
    assert_eq!(change.after.points_deducted, 1.0);
    assert_eq!(change.after.final_score, None, "nothing graded locally yet");

    let lines = writer.submission_changes(KEY).unwrap();
    assert_eq!(lines.len(), 3, "one line per changed field");
    assert_eq!(
        (lines[0].field.as_str(), lines[0].source.as_str()),
        ("status", "cli")
    );
    assert_eq!(
        (lines[0].old.clone(), lines[0].new.clone()),
        (json!("none"), json!("late"))
    );
    assert_eq!(lines[1].field, "seconds_late");
    assert_eq!(
        (lines[1].old.clone(), lines[1].new.clone()),
        (json!(0), json!(86_400))
    );
    assert_eq!(lines[2].field, "points_deducted");
    assert_eq!(
        (lines[2].old.clone(), lines[2].new.clone()),
        (json!(0.0), json!(1.0))
    );
    assert!(lines[0].at > 0);
}

#[tokio::test]
async fn a_status_write_fails_loudly_when_canvas_reports_another_value() {
    let (dir, _canvas) = status_canvas_then(json!([{
        "user_id": 10, "submitted_at": "2026-11-01T00:00:00Z",
        "late_policy_status": "extended", "seconds_late": 43_200, "points_deducted": 0.0
    }]))
    .await;
    let writer = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    let err = writer
        .set_submission_status(KEY, 10, "late", Some(1.0))
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("extended"),
        "shows Canvas's actual status: {err}"
    );
    assert!(
        err.contains("43200"),
        "shows Canvas's actual seconds: {err}"
    );
}

#[tokio::test]
async fn non_finite_or_overflowing_days_are_errors_not_panics() {
    let (dir, _canvas) = status_canvas().await;
    let writer = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    for bad in [f64::INFINITY, f64::NAN, 1e300] {
        let err = writer
            .set_submission_status(KEY, 10, "late", Some(bad))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("days must be"), "{bad}: {err}");
    }
}

#[tokio::test]
async fn a_rejected_status_write_logs_nothing() {
    use wiremock::matchers::method;

    let (dir, canvas) = status_canvas().await;
    let writer = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "errors": [{"message": "Extended submission status requires the feature to be enabled"}]
        })))
        .mount(&canvas)
        .await;

    let err = writer
        .set_submission_status(KEY, 10, "extended", None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("requires the feature"), "{err}");
    assert!(
        !dir.path()
            .join("courses/1/2/logs/submission_changes.jsonl")
            .exists(),
        "a failed write must not log"
    );
    assert!(
        writer
            .set_submission_status(KEY, 10, "missing", Some(2.0))
            .await
            .is_err(),
        "days only applies to late"
    );
    assert!(
        writer
            .set_submission_status(KEY, 10, "absent", None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cached_rows_match_the_fresh_read_and_skip_canvas() {
    let (dir, canvas) = status_canvas().await;
    let reader = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Gui).unwrap();
    assert!(
        reader.submissions_cached(KEY).unwrap().is_none(),
        "nothing is cached before the first read"
    );

    let fresh = reader.submissions(KEY).await.unwrap();
    assert_eq!(fresh.len(), 1);
    let cached = reader.submissions_cached(KEY).unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&cached).unwrap(),
        serde_json::to_value(&fresh).unwrap(),
        "one mapper serves both reads"
    );

    let hits = canvas
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path().ends_with("/submissions"))
        .count();
    assert_eq!(hits, 1, "the cached read must not call Canvas");
}

/// Answers one body until a grade PUT arrives, another after (as Canvas
/// would once a grade is posted).
struct BeforeAfterPut {
    put: Arc<std::sync::atomic::AtomicBool>,
    before: serde_json::Value,
    after: serde_json::Value,
}

impl wiremock::Respond for BeforeAfterPut {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        let body = if self.put.load(std::sync::atomic::Ordering::SeqCst) {
            &self.after
        } else {
            &self.before
        };
        ResponseTemplate::new(200).set_body_json(body)
    }
}

/// Records that a grade PUT arrived.
struct RecordPut(Arc<std::sync::atomic::AtomicBool>);

impl wiremock::Respond for RecordPut {
    fn respond(&self, _: &wiremock::Request) -> ResponseTemplate {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        ResponseTemplate::new(200).set_body_json(json!({}))
    }
}

/// A graded workspace and a Canvas assignment with the given `muted` flag
/// whose one ungraded row reads back after the PUT as graded 5, with
/// `posted_at` (`None` = hidden from the student). Scores only, no missing
/// marks, so the PUT for student 10 is the only write.
/// Canvas with one submitted student. Like real Canvas, the assignment reads
/// as muted whatever its posting policy (no grade is posted yet).
async fn visibility_canvas(
    post_manually: bool,
    posted_before: Option<&str>,
    posted_at: Option<&str>,
) -> (tempfile::TempDir, MockServer, Service) {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
    graded(&service).await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 2, "name": "Lab", "points_possible": 5, "muted": true,
            "post_manually": post_manually
        })))
        .mount(&canvas)
        .await;
    let put = Arc::new(std::sync::atomic::AtomicBool::new(false));
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(BeforeAfterPut {
            put: put.clone(),
            before: json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z",
                 "workflow_state": "submitted", "posted_at": posted_before}
            ]),
            after: json!([
                {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z",
                 "workflow_state": "graded", "entered_score": 5.0, "posted_at": posted_at}
            ]),
        })
        .mount(&canvas)
        .await;
    Mock::given(method("PUT"))
        .and(path("/api/v1/courses/1/assignments/2/submissions/10"))
        .respond_with(RecordPut(put))
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();
    (dir, canvas, publisher)
}

fn scores_only() -> PublishOptions {
    PublishOptions {
        no_rubric: true,
        no_mark_missing: true,
        ..PublishOptions::default()
    }
}

/// Sends `plan` with `options` plus `confirm` and its plan id.
async fn send(
    publisher: &Service,
    plan: &PublishReport,
    options: PublishOptions,
) -> tata_service::Result<PublishReport> {
    publisher
        .publish_grades(
            KEY,
            PublishOptions {
                confirm: true,
                plan_id: Some(plan.plan_id.clone()),
                ..options
            },
        )
        .await
}

async fn writes(canvas: &MockServer) -> usize {
    canvas
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() != "GET")
        .count()
}

#[tokio::test]
async fn a_dry_run_on_an_automatic_assignment_warns_and_sends_nothing() {
    let (_dir, canvas, publisher) = visibility_canvas(false, None, None).await;

    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();

    assert!(plan.dry_run && plan.outcome.is_none());
    assert!(
        !plan.grades_hidden,
        "grades post automatically, though Canvas reads the assignment as muted"
    );
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.contains("`tata grades hold`), or send anyway (--allow-unmuted)")),
        "{:?}",
        plan.blockers
    );
    assert_eq!(writes(&canvas).await, 0);
}

#[tokio::test]
async fn sending_into_an_automatic_assignment_is_refused_and_sends_nothing() {
    let (dir, canvas, publisher) = visibility_canvas(false, None, None).await;
    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();

    let err = send(&publisher, &plan, scores_only()).await.unwrap_err();

    assert!(
        err.to_string()
            .contains("`tata grades hold`), or send anyway (--allow-unmuted)"),
        "{err}"
    );
    assert_eq!(writes(&canvas).await, 0);
    assert!(!dir.path().join("courses/1/2/canvas/publish.json").exists());
}

#[tokio::test]
async fn changing_a_grade_the_student_can_already_see_is_refused() {
    // Manual posting does not hide a row that was posted before: a new
    // grade there shows at once.
    let posted = Some("2026-11-02T00:00:00Z");
    let (_dir, canvas, publisher) = visibility_canvas(true, posted, posted).await;
    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();
    assert!(plan.grades_hidden);
    assert!(
        plan.blockers
            .iter()
            .any(|b| b.contains("Ada Lovelace (10) can already see their grade")),
        "{:?}",
        plan.blockers
    );

    let err = send(&publisher, &plan, scores_only()).await.unwrap_err();
    assert!(err.to_string().contains("Hide grades"), "{err}");
    assert_eq!(writes(&canvas).await, 0);
}

#[tokio::test]
async fn allow_unmuted_sends_into_a_visible_assignment() {
    let (_dir, canvas, publisher) =
        visibility_canvas(false, None, Some("2026-12-05T12:00:00Z")).await;
    // The dry run's options need not carry the switch; it only permits the
    // send.
    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();

    let done = send(
        &publisher,
        &plan,
        PublishOptions {
            allow_unmuted: true,
            ..scores_only()
        },
    )
    .await
    .unwrap();

    let outcome = done.outcome.unwrap();
    assert_eq!(outcome.posted_ids, [10]);
    assert_eq!((outcome.hidden, outcome.visible_ids), (0, vec![10]));
    assert!(!done.grades_hidden);
    assert_eq!(writes(&canvas).await, 1);
}

#[tokio::test]
async fn sending_into_a_muted_assignment_posts_and_checks_grades_stay_hidden() {
    let (dir, canvas, publisher) = visibility_canvas(true, None, None).await;
    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();
    assert!(plan.grades_hidden);
    assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);

    let done = send(&publisher, &plan, scores_only()).await.unwrap();

    let outcome = done.outcome.unwrap();
    assert_eq!(outcome.posted_ids, [10]);
    assert!(outcome.mismatches.is_empty(), "{:?}", outcome.mismatches);
    assert_eq!(outcome.hidden, 1, "posted_at stayed null");
    assert_eq!(outcome.visible_ids, Vec::<u64>::new());
    assert_eq!(writes(&canvas).await, 1);
    assert!(dir.path().join("courses/1/2/canvas/publish.json").exists());
}

#[tokio::test]
async fn a_posted_grade_that_reached_the_student_fails_the_send() {
    // Muted when planned, yet Canvas released the grade (say the teacher
    // unmuted it mid-send).
    let (dir, canvas, publisher) =
        visibility_canvas(true, None, Some("2026-12-05T12:00:00Z")).await;
    let plan = publisher.publish_grades(KEY, scores_only()).await.unwrap();

    let err = send(&publisher, &plan, scores_only())
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("released 1 to students"), "{err}");
    assert!(err.contains("Ada Lovelace (10)"), "{err}");
    assert_eq!(writes(&canvas).await, 1, "the grade itself was sent");
    assert!(
        dir.path().join("courses/1/2/canvas/publish.json").exists(),
        "what was posted is still recorded"
    );
}

#[tokio::test]
async fn importing_says_what_students_hand_in() {
    use tata_service::WorkSource;
    use wiremock::matchers::method;

    let (dir, _llm, _) = fixture().await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!([{"id": 1, "name": "Course"}])),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 2, "name": "Lab"},
            {"id": 3, "name": "Forum", "discussion_topic": {"id": 30, "title": "Forum"}},
            {"id": 4, "name": "Quiz", "quiz_id": 40},
            {"id": 5, "name": "Exam", "is_quiz_lti_assignment": true}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(
            json!({"id": 3, "name": "Forum", "discussion_topic": {"id": 30, "title": "Forum"}}),
        ))
        .mount(&canvas)
        .await;
    let service = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();

    let listed: Vec<_> = service
        .canvas_assignments(1)
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.source)
        .collect();
    assert_eq!(
        listed,
        [
            WorkSource::Assignment,
            WorkSource::Discussion { topic_id: 30 },
            WorkSource::Quiz { quiz_id: Some(40) },
            WorkSource::Quiz { quiz_id: None },
        ]
    );

    let key = AssignmentKey {
        course_id: 1,
        assignment_id: 3,
    };
    // A workspace that predates the discussion prompt gets it on import.
    std::fs::remove_file(dir.path().join("library/prompts/discussion.md")).unwrap();
    let added = service.import_assignment(key).await.unwrap();
    assert_eq!(added.source, WorkSource::Discussion { topic_id: 30 });
    assert!(dir.path().join("library/prompts/discussion.md").is_file());
    assert_eq!(
        service.grading_setup(key).unwrap().prompts,
        ["system", "discussion"]
    );
    assert_eq!(
        service.assignment_status(key).unwrap().source,
        added.source,
        "the kind is kept in the workspace"
    );
    let json = serde_json::to_value(&added).unwrap();
    assert_eq!(
        json["source"],
        json!({"kind": "discussion", "topic_id": 30})
    );
}

#[tokio::test]
async fn an_assignment_can_be_graded_from_a_discussion_topic() {
    use tata_service::WorkSource;
    use wiremock::matchers::method;

    let (dir, _llm, _) = fixture().await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/discussion_topics"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": 7, "title": "Week 1", "published": true},
            {"id": 8, "title": "Groups", "group_category_id": 3, "assignment_id": 9},
            {"id": 6, "title": "Welcome", "is_announcement": true}
        ])))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/discussion_topics/7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 7, "title": "Week 1"})))
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/discussion_topics/404"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&canvas)
        .await;
    let service = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();

    let linked = service.link_discussion(KEY, Some(7)).await.unwrap();
    assert_eq!(linked.source, WorkSource::Discussion { topic_id: 7 });
    assert_eq!(
        service.grading_setup(KEY).unwrap().prompts,
        ["system", "discussion"],
        "the discussion prompt is added"
    );
    let topics = service.canvas_discussions(1).await.unwrap();
    let seen: Vec<_> = topics
        .iter()
        .map(|t| (t.id, t.group, t.assignment_id, t.used_by.clone()))
        .collect();
    assert_eq!(
        seen,
        [(7, false, None, vec![KEY]), (8, true, Some(9), vec![])]
    );

    let err = service.link_discussion(KEY, Some(404)).await.unwrap_err();
    assert!(err.to_string().contains("could not find"), "{err}");
    assert_eq!(
        service.assignment_status(KEY).unwrap().source,
        WorkSource::Discussion { topic_id: 7 },
        "a failed link changes nothing"
    );

    let back = service.link_discussion(KEY, None).await.unwrap();
    assert_eq!(back.source, WorkSource::Assignment);
}

#[test]
fn participation_counts_what_each_student_wrote() {
    use tata_core::discussion::{Context, Entry, Posts, Thread, ThreadEntry};

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (dir, _llm, service) = rt.block_on(fixture());
    let ws = Workspace::open(dir.path()).unwrap();
    let course = ws.course(1).unwrap();
    let lab = ws.assignments(&course).unwrap().remove(0);
    let err = service.participation(KEY).unwrap_err();
    assert!(
        err.to_string().contains("not graded from a discussion"),
        "{err}"
    );
    let forum = ws
        .set_source(
            &lab,
            tata_core::workspace::Source::Discussion { topic_id: 5 },
        )
        .unwrap();
    std::fs::remove_dir_all(forum.raw_dir()).unwrap();

    let entry = |id: u64, reply: bool, text: &str, at: &str| Entry {
        id,
        parent: reply.then(Context::default),
        created_at: Some(at.to_owned()),
        message: format!("<p>{text}</p>"),
        ..Entry::default()
    };
    let ada = Posts {
        topic: "Week 1".into(),
        author: "Ada Lovelace".into(),
        due_at: Some("2026-11-05T00:00:00Z".into()),
        entries: vec![
            entry(
                1,
                false,
                "A long enough first post here",
                "2026-11-01T00:00:00Z",
            ),
            entry(2, true, "Agreed!", "2026-11-02T00:00:00Z"),
            entry(
                3,
                true,
                "I would add one more example here",
                "2026-11-06T00:00:00Z",
            ),
        ],
    };
    let raw = forum.raw_dir().join("10");
    std::fs::create_dir_all(&raw).unwrap();
    std::fs::write(
        raw.join("discussion.json"),
        serde_json::to_string(&ada).unwrap(),
    )
    .unwrap();
    let thread = Thread {
        topic: "Week 1".into(),
        entries: vec![
            ThreadEntry {
                id: 1,
                author_id: 10,
                author: "Ada".into(),
                ..ThreadEntry::default()
            },
            ThreadEntry {
                id: 9,
                author_id: 12,
                author: "Bo".into(),
                parent_id: Some(1),
                ..ThreadEntry::default()
            },
        ],
    };
    std::fs::write(
        forum.dir.join("thread.json"),
        serde_json::to_string(&thread).unwrap(),
    )
    .unwrap();
    std::fs::write(
        forum.config_path(),
        std::fs::read_to_string(forum.config_path()).unwrap()
            + "\n[discussion]\nrequired_posts = 1\nrequired_replies = 2\nmin_words = 3\n",
    )
    .unwrap();

    let p = service.participation(KEY).unwrap();
    assert_eq!(p.topic.as_deref(), Some("Week 1"));
    assert_eq!(
        (p.required_posts, p.required_replies, p.min_words),
        (1, 2, 3)
    );
    let names: Vec<&str> = p.students.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["Ada Lovelace", "Alan Turing"],
        "everyone on the roster"
    );
    let a = &p.students[0];
    assert_eq!(
        (a.posts, a.replies, a.counted_posts, a.counted_replies),
        (1, 2, 1, 1)
    );
    assert_eq!((a.late, a.replies_received, a.words), (1, 1, 14));
    assert_eq!(a.meets, Some(false), "\"Agreed!\" is too short to count");
    assert_eq!(a.last_at.as_deref(), Some("2026-11-06T00:00:00Z"));
    let b = &p.students[1];
    assert_eq!((b.posts, b.replies, b.meets), (0, 0, Some(false)));

    let text = service.discussion_thread(KEY, Some(10)).unwrap();
    assert!(text.starts_with("# Week 1"), "{text}");
    assert!(text.contains("## Ada · ★ this student"), "{text}");
    assert!(text.contains("### ↳ Bo to Ada"), "{text}");
    std::fs::remove_file(forum.dir.join("thread.json")).unwrap();
    let err = service.discussion_thread(KEY, None).unwrap_err();
    assert!(err.to_string().contains("not been fetched"), "{err}");
}

#[tokio::test]
async fn an_ungraded_topic_is_imported_on_its_own_and_never_published() {
    use tata_service::WorkSource;
    use wiremock::matchers::method;

    let (dir, _llm, _) = fixture().await;
    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!([{"id": 1, "name": "CS 1010"}])),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": 3, "name": "Lab"}])))
        .mount(&canvas)
        .await;
    for (id, body) in [
        (7, json!({"id": 7, "title": "Introductions"})),
        (8, json!({"id": 8, "title": "Graded", "assignment_id": 9})),
        (3, json!({"id": 3, "title": "Same id"})),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/courses/1/discussion_topics/{id}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&canvas)
            .await;
    }
    let service = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Cli).unwrap();

    let err = service.import_topic(1, 8).await.unwrap_err();
    assert!(err.to_string().contains("import 1/9 instead"), "{err}");
    let err = service.import_topic(1, 3).await.unwrap_err();
    assert!(err.to_string().contains("same id"), "{err}");

    let topic = service.import_topic(1, 7).await.unwrap();
    assert_eq!(topic.source, WorkSource::Topic { topic_id: 7 });
    let key = topic.key;
    assert_eq!(key.assignment_id, 7);
    assert_eq!(service.assignment_status(key).unwrap().source, topic.source);
    assert_eq!(
        service.grading_setup(key).unwrap().prompts,
        ["system", "discussion"]
    );
    let again = service.import_topic(1, 7).await.unwrap();
    assert_eq!(again.key, key, "importing again keeps it");

    let err = service
        .publish_grades(key, tata_service::PublishOptions::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("no Canvas assignment"), "{err}");
    let err = service.link_discussion(key, None).await.unwrap_err();
    assert!(err.to_string().contains("no Canvas assignment"), "{err}");
}

#[test]
fn a_quiz_report_replaces_every_students_answers() {
    use tata_service::WorkSource;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (dir, _llm, service) = rt.block_on(fixture());
    let csv = dir.path().join("report.csv");
    std::fs::write(
        &csv,
        "Name,ID,SectionIDs,SectionNames,Submitted,ElapsedTime,Attempt,\
         ItemID,ItemType,One A,EarnedPoints,Status,ItemID,ItemType,One B,EarnedPoints,Status,\
         ItemID,ItemType,Two,EarnedPoints,Status,NumberOfCorrect,NumberOfIncorrect,NoResponse,\
         PointsPossible,OverallScore\n\
         Ada Lovelace,10,1,S,2026-10-10 18:00:00 UTC,1,1,1,essay,Mine,,Not Graded,2,essay,,,\
         Not Attempted,3,essay,,,No Answer,0,0,1,10,0\n\
         Alan Turing,11,1,S,2026-10-10 19:00:00 UTC,1,1,1,essay,,,Not Attempted,2,essay,B,,\
         Not Graded,3,essay,Two,,Not Graded,0,0,0,10,0\n",
    )
    .unwrap();

    let err = service.import_quiz_report(KEY, &csv).unwrap_err();
    assert!(err.to_string().contains("handed in"), "{err}");

    let ws = Workspace::open(dir.path()).unwrap();
    let course = ws.course(1).unwrap();
    let lab = ws.assignments(&course).unwrap().remove(0);
    std::fs::remove_dir_all(lab.raw_dir()).unwrap();
    let imported = service.import_quiz_report(KEY, &csv).unwrap();
    assert_eq!((imported.students, imported.blank_answers), (2, 1));
    let labels: Vec<(&str, usize)> = imported
        .questions
        .iter()
        .map(|q| (q.label.as_str(), q.variants))
        .collect();
    assert_eq!(labels, [("Q1", 2), ("Q2", 1)]);
    assert_eq!(
        service.assignment_status(KEY).unwrap().source,
        WorkSource::Quiz { quiz_id: None }
    );
    assert_eq!(
        service.grading_setup(KEY).unwrap().prompts,
        ["system", "exam"],
        "the exam prompt is added"
    );
    assert!(lab.raw_dir().join("10").join("quiz.json").is_file());
    assert!(lab.dir.join("quiz/questions.json").is_file());

    // Only Alan in the next report: Ada's answers go.
    let only_alan: Vec<String> = std::fs::read_to_string(&csv)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with("Ada"))
        .map(str::to_owned)
        .collect();
    let only_alan = only_alan.join("\n");
    std::fs::write(&csv, only_alan).unwrap();
    let again = service.import_quiz_report(KEY, &csv).unwrap();
    assert_eq!(again.students, 1);
    assert!(!lab.raw_dir().join("10").exists());
}

#[tokio::test]
async fn a_quiz_is_graded_one_question_at_a_time() {
    use wiremock::matchers::body_string_contains;

    let (dir, _llm, service) = fixture().await;
    // A model that answers whichever question it is asked about.
    let model = MockServer::start().await;
    for (slug, rating) in [
        ("defines_an_agent", "correct"),
        ("names_a_sensor", "incorrect"),
    ] {
        let reply = json!({slug: {"chain_of_thought": "…", "rating": rating, "feedback": null}});
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains(format!("\\\"{slug}\\\"")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
            })))
            .mount(&model)
            .await;
    }
    let ws = Workspace::open(dir.path()).unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Provider, "quizmock"),
        format!(
            "base_url = '{}/v1'\nmodel = 'm'\nmode = 'json'\n",
            model.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Rubric, "quiz"),
        "[[criterion]]\nname = 'Defines an agent'\nquestion = 'Q1'\ndesc = 'd'\nrating = 'binary'\npts = 4\n\
         [[criterion]]\nname = 'Names a sensor'\nquestion = 'Q2'\ndesc = 'd'\nrating = 'binary'\npts = 2\n",
    )
    .unwrap();
    let lab = ws.assignments(&ws.course(1).unwrap()).unwrap().remove(0);
    std::fs::remove_dir_all(lab.raw_dir()).unwrap();
    let csv = dir.path().join("report.csv");
    let report = |ada_two: &str| {
        format!(
            "Name,ID,SectionIDs,SectionNames,Submitted,ElapsedTime,Attempt,\
             ItemID,ItemType,Agent A,EarnedPoints,Status,ItemID,ItemType,Agent B,EarnedPoints,Status,\
             ItemID,ItemType,Sensor,EarnedPoints,Status,NumberOfCorrect,NumberOfIncorrect,NoResponse,\
             PointsPossible,OverallScore\n\
             Ada Lovelace,10,1,S,,1,1,1,essay,It acts,,Not Graded,2,essay,,,Not Attempted,\
             3,essay,{ada_two},,{},0,0,0,6,0\n\
             Alan Turing,11,1,S,,1,1,1,essay,,,Not Attempted,2,essay,It senses,,Not Graded,\
             3,essay,Camera,,Not Graded,0,0,0,6,0\n",
            if ada_two.is_empty() {
                "No Answer"
            } else {
                "Not Graded"
            }
        )
    };
    std::fs::write(&csv, report("")).unwrap();
    service.import_quiz_report(KEY, &csv).unwrap();
    std::fs::write(
        lab.dir.join("quiz/key.toml"),
        "[[question]]\nlabel = 'Q1'\nanswer = 'Perceives and acts.'\n",
    )
    .unwrap();
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("quiz".into()),
                provider: Some("quizmock".into()),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let sink: Sink = Arc::new(|_| {});
    let run = || async {
        service
            .run(
                KEY,
                &[StageName::Convert, StageName::Grade],
                RunOptions::default(),
                &tokio_util::sync::CancellationToken::new(),
                &sink,
            )
            .await
            .unwrap()
    };
    let calls = || {
        let model = &model;
        async move { model.received_requests().await.unwrap_or_default().len() }
    };

    run().await;
    // Ada's blank Q2 never reaches the model: 1 + 2 calls.
    assert_eq!(calls().await, 3);
    let ada = service.grade(KEY, 10).unwrap();
    let rows: Vec<(&str, &str, Option<&str>)> = ada
        .criteria
        .iter()
        .map(|c| {
            (
                c.criterion.as_str(),
                c.rating.as_str(),
                c.feedback.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("defines_an_agent", "correct", None),
            ("names_a_sensor", "incorrect", Some("No answer submitted."))
        ]
    );
    let first = model.received_requests().await.unwrap();
    let asked_about_q1 = first
        .iter()
        .map(|r| String::from_utf8_lossy(&r.body).into_owned())
        .find(|b| b.contains("defines_an_agent"))
        .unwrap();
    assert!(
        asked_about_q1.contains("Perceives and acts."),
        "the key is the reference"
    );
    assert!(
        !asked_about_q1.contains("Camera"),
        "only that question's answer is sent"
    );

    run().await;
    assert_eq!(calls().await, 3, "nothing changed, nothing asked");

    // Ada answers Q2 now: only that question is graded again.
    std::fs::write(&csv, report("A thermometer")).unwrap();
    service.import_quiz_report(KEY, &csv).unwrap();
    run().await;
    assert_eq!(calls().await, 4);
    let ada = service.grade(KEY, 10).unwrap();
    assert_eq!(ada.criteria[1].feedback, None);

    let q1 = service.question_review(KEY, "q1").unwrap();
    assert_eq!(q1.labels, ["Q1", "Q2"]);
    assert_eq!(q1.versions.len(), 2, "Agent A and Agent B");
    assert_eq!(q1.graded_by, ["defines_an_agent"]);
    let answers: Vec<(&str, &str, Option<&str>, Vec<&str>)> = q1
        .students
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.item_id.as_str(),
                s.answer.as_deref(),
                s.criteria.iter().map(|c| c.rating.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        answers,
        [
            ("Ada Lovelace", "1", Some("It acts"), vec!["correct"]),
            ("Alan Turing", "2", Some("It senses"), vec!["correct"]),
        ]
    );
    let err = service.question_review(KEY, "Q9").unwrap_err();
    assert!(err.to_string().contains("Q1, Q2"), "{err}");

    service.export_grades(KEY).unwrap();
    let sheet = std::fs::read_to_string(lab.dir.join("export/quiz-questions.csv")).unwrap();
    let lines: Vec<&str> = sheet.trim_start_matches('\u{feff}').lines().collect();
    assert_eq!(
        lines,
        [
            "Student,ID,Question,Version,Points,Out of,Comment",
            "Ada Lovelace,10,Q1,1,4,4,",
            "Ada Lovelace,10,Q2,3,0,2,",
            "Alan Turing,11,Q1,2,4,4,",
            "Alan Turing,11,Q2,3,0,2,",
        ]
    );
}

#[test]
fn a_quiz_key_is_written_to_fill_in_and_checked() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (dir, _llm, service) = rt.block_on(fixture());
    let err = service.quiz_key(KEY).unwrap_err();
    assert!(err.to_string().contains("import the quiz report"), "{err}");

    let ws = Workspace::open(dir.path()).unwrap();
    let lab = ws.assignments(&ws.course(1).unwrap()).unwrap().remove(0);
    std::fs::remove_dir_all(lab.raw_dir()).unwrap();
    let csv = dir.path().join("report.csv");
    std::fs::write(
        &csv,
        "Name,ID,SectionIDs,SectionNames,Submitted,ElapsedTime,Attempt,\
         ItemID,ItemType,One,EarnedPoints,Status,NumberOfCorrect,NumberOfIncorrect,NoResponse,\
         PointsPossible,OverallScore\n\
         Ada Lovelace,10,1,S,,1,1,1,essay,Mine,,Not Graded,0,0,0,1,0\n",
    )
    .unwrap();
    service.import_quiz_report(KEY, &csv).unwrap();

    let first = service.quiz_key(KEY).unwrap();
    assert!(first.created);
    assert_eq!(first.missing, ["Q1"]);
    let path = std::path::PathBuf::from(&first.path);
    let filled = std::fs::read_to_string(&path).unwrap().replacen(
        "answer = \"\"\"\n\"\"\"",
        "answer = \"Acts.\"",
        1,
    );
    std::fs::write(&path, filled).unwrap();
    let again = service.quiz_key(KEY).unwrap();
    assert!(!again.created, "an existing key is never overwritten");
    assert_eq!(again.missing, Vec::<String>::new());

    // Written from the Questions tab: shown with the question, removed
    // when emptied, and refused for a version the question does not have.
    let saved = service
        .set_quiz_answer(KEY, "Q1", None, "  Perceives and acts.  ")
        .unwrap();
    assert_eq!(saved.missing, Vec::<String>::new());
    let review = service.question_review(KEY, "Q1").unwrap();
    assert_eq!(review.reference, "Perceives and acts.");
    service
        .set_quiz_answer(KEY, "Q1", Some("1"), "A thermostat")
        .unwrap();
    let review = service.question_review(KEY, "Q1").unwrap();
    assert_eq!(review.versions[0].reference, "A thermostat");
    let emptied = service.set_quiz_answer(KEY, "Q1", None, "").unwrap();
    assert_eq!(
        emptied.missing,
        Vec::<String>::new(),
        "the version still has one"
    );
    assert!(service.set_quiz_answer(KEY, "Q1", Some("99"), "x").is_err());
    assert!(service.set_quiz_answer(KEY, "Q9", None, "x").is_err());
}

#[tokio::test]
async fn a_classic_quiz_gets_scores_and_comments_per_question() {
    use wiremock::matchers::{body_string_contains, method};

    let (dir, _llm, service) = fixture().await;
    let model = MockServer::start().await;
    for (slug, reply) in [
        (
            "defines_an_agent",
            json!({"rating": "correct", "feedback": "Clear."}),
        ),
        (
            "names_a_sensor",
            json!({"rating": "incorrect", "feedback": "Not a sensor."}),
        ),
    ] {
        let mut grade = reply;
        grade["chain_of_thought"] = json!("…");
        let reply = json!({ slug: grade });
        Mock::given(path("/v1/chat/completions"))
            .and(body_string_contains(format!("\\\"{slug}\\\"")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"finish_reason": "stop", "message": {"content": reply.to_string()}}]
            })))
            .mount(&model)
            .await;
    }
    let ws = Workspace::open(dir.path()).unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Provider, "quizmock"),
        format!(
            "base_url = '{}/v1'\nmodel = 'm'\nmode = 'json'\n",
            model.uri()
        ),
    )
    .unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Rubric, "quiz"),
        "[[criterion]]\nname = 'Defines an agent'\nquestion = 'Q1'\ndesc = 'd'\nrating = 'binary'\npts = 4\n\
         [[criterion]]\nname = 'Names a sensor'\nquestion = 'Q2'\ndesc = 'd'\nrating = 'binary'\npts = 1\n",
    )
    .unwrap();
    let lab = ws.assignments(&ws.course(1).unwrap()).unwrap().remove(0);
    std::fs::remove_dir_all(lab.raw_dir()).unwrap();
    let csv = dir.path().join("report.csv");
    std::fs::write(
        &csv,
        "name,id,sis_id,section,section_id,section_sis_id,submitted,attempt,\
         \"501: What is an agent?\",4.0,\"502: Name a sensor\",2.0,n correct,n incorrect,score\n\
         Ada Lovelace,10,,S,1,,2026-10-10T18:32:22Z,1,It acts,,A dial,,0,0,0\n\
         Alan Turing,11,,S,1,,2026-10-10T19:00:00Z,1,It senses,,Camera,,0,0,0\n",
    )
    .unwrap();
    service.import_quiz_report(KEY, &csv).unwrap();
    let toml_path = lab.dir.join("assignment.toml");
    let text = std::fs::read_to_string(&toml_path).unwrap();
    std::fs::write(
        &toml_path,
        text.replacen("kind = \"quiz\"", "kind = \"quiz\"\nquiz_id = 7", 1),
    )
    .unwrap();
    service
        .set_grading_setup(
            KEY,
            &SettingsPatch {
                rubric: Some("quiz".into()),
                provider: Some("quizmock".into()),
                ..SettingsPatch::default()
            },
        )
        .unwrap();
    let sink: Sink = Arc::new(|_| {});
    service
        .run(
            KEY,
            &[StageName::Convert, StageName::Grade],
            RunOptions::default(),
            &tokio_util::sync::CancellationToken::new(),
            &sink,
        )
        .await
        .unwrap();

    let canvas = MockServer::start().await;
    std::fs::write(
        dir.path().join("tata.toml"),
        format!("[canvas]\nbase_url = '{}'\n", canvas.uri()),
    )
    .unwrap();
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/quizzes/7/submissions"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"quiz_submissions": [
                {"id": 70, "user_id": 10, "attempt": 1, "workflow_state": "pending_review"},
                {"id": 71, "user_id": 11, "attempt": null, "workflow_state": "untaken"}
            ]})),
        )
        .mount(&canvas)
        .await;
    let publisher = Service::open(dir.path(), Arc::new(TokenSecrets), Source::Mcp).unwrap();

    let dry = publisher
        .publish_quiz_questions(KEY, &tata_service::QuizPublishOptions::default())
        .await
        .unwrap();
    assert!(dry.dry_run);
    assert_eq!(dry.students, 1);
    let rows: Vec<(&str, &str, f64, f64, &str)> = dry
        .rows
        .iter()
        .map(|r| {
            (
                r.question.as_str(),
                r.item_id.as_str(),
                r.points,
                r.max_points,
                r.comment.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("Q1", "501", 4.0, 4.0, "Clear."),
            ("Q2", "502", 0.0, 2.0, "Not a sensor.")
        ]
    );
    assert_eq!(dry.scaled, ["Q2 is worth 2 on Canvas and 1 in the rubric"]);
    assert_eq!(
        dry.skipped,
        [(
            "Alan Turing".to_owned(),
            "the attempt is not handed in yet".to_owned()
        )]
    );

    let err = publisher
        .publish_quiz_questions(
            KEY,
            &tata_service::QuizPublishOptions {
                confirm: true,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("dry run"), "{err}");

    Mock::given(method("PUT"))
        .and(path("/api/v1/courses/1/quizzes/7/submissions/70"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&canvas)
        .await;
    let sent = publisher
        .publish_quiz_questions(
            KEY,
            &tata_service::QuizPublishOptions {
                confirm: true,
                plan_id: Some(dry.plan_id.clone()),
                student: None,
            },
        )
        .await
        .unwrap();
    assert_eq!((sent.sent, sent.failed.len()), (Some(1), 0));
    let put = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.method.as_str() == "PUT")
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&put.body).unwrap();
    assert_eq!(
        body,
        json!({"quiz_submissions": [{"attempt": 1, "questions": {
            "501": {"score": 4.0, "comment": "Clear."},
            "502": {"score": 0.0, "comment": "Not a sensor."}
        }}]})
    );
}
