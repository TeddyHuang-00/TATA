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
use tata_pipeline::Secrets;
use tata_service::{
    AssignmentKey, JobState, OverrideRequest, Service, SettingsPatch, StageName, StageState,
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

#[tokio::test]
async fn publishing_is_a_dry_run_until_confirmed() {
    use wiremock::matchers::method;

    let (dir, _llm, service) = fixture().await;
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
        .start_run(KEY, vec![StageName::Convert, StageName::Grade])
        .unwrap();
    assert_eq!(wait(&service, job.job_id).await.state, JobState::Finished);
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
                .set_body_json(json!({"id": 2, "name": "Lab", "points_possible": 5})),
        )
        .mount(&canvas)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/courses/1/assignments/2/submissions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"user_id": 10, "submitted_at": "2026-11-01T00:00:00Z", "entered_score": 5.0,
             "rubric_assessment": {"_q": {"points": 3.0}, "_s": {"points": 2.0}}},
            {"user_id": 11, "submitted_at": null}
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
    let plan = publisher.publish_grades(KEY, false).await.unwrap();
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
    assert!(!plan.grades[0].changes);
    assert_eq!(plan.mark_missing, ["Alan Turing"]);
    assert_eq!(plan.existing_rubric, None);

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
    let done = publisher.publish_grades(KEY, true).await.unwrap();
    let outcome = done.outcome.unwrap();
    assert!(!done.dry_run && outcome.created_rubric);
    assert_eq!((outcome.posted, outcome.marked_missing), (1, 1));
    assert_eq!(
        outcome.mismatches,
        Vec::<String>::new(),
        "Canvas reads back what was posted"
    );
    let posted = canvas
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.method.as_str() == "PUT" && r.url.path().ends_with("/submissions/10"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&posted.body).unwrap();
    assert_eq!(body["rubric_assessment"]["_s"]["comments"], "Clear names.");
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
