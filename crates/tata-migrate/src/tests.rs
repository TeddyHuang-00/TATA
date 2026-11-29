use std::path::Path;

use pretty_assertions::assert_eq;
use tata_core::workspace::{LibraryKind, Workspace};

use super::*;

fn put(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A small v1 data folder: one course, one lab, two students, plus an exam.
fn v1_folder(dir: &Path) -> PathBuf {
    let v1 = dir.join("data");
    put(
        &dir.join(".env"),
        "CANVAS_BASE_URL=https://canvas.example.edu\nCANVAS_ACCESS_TOKEN=secret\n",
    );
    put(&v1.join("config.toml"), "[fetch]\ncourse_id = 5\n");
    put(&v1.join("alias.toml"), "[course]\n5 = \"Intro to AI\"\n");
    put(
        &v1.join("rubrics/lab.toml"),
        "[[criterion]]\nname = 'Q1'\ndesc = 'Loads data'\nrating = 'binary'\npts = 6\n\
         [[criterion]]\nname = 'Style'\ndesc = 'Readable'\nrating = 'ternary'\npts = 4\n",
    );
    put(&v1.join("prompt/system.md"), "Grade kindly.");
    put(&v1.join("prompt/lab.md"), "This is a lab.");
    put(
        &v1.join("providers/local.toml"),
        "base_url = 'http://127.0.0.1:9/v1'\napi_key = 'x'\nmodel = 'm'\nmode = 'json_mode'\n",
    );
    put(
        &v1.join("5/alias.toml"),
        "[assignment]\n7 = \"Lab 1\"\n[student]\n10 = \"Doe, Jane\"\n11 = \"Roe, Rich\"\n",
    );
    put(
        &v1.join("5/7/config.toml"),
        "[grading]\nrubric = \"rubrics/lab.toml\"\nsystem_prompt = [\"prompt/system.md\", \"prompt/lab.md\"]\n\
         provider = \"local\"\nmax_parallel_tasks = 2\n[scoring]\nreport_detail = \"slim\"\n",
    );
    put(&v1.join("5/7/assignment.md"), "# Lab 1\n\nLoad the data.");
    put(&v1.join("5/7/raw/10.py"), "print('ok')");
    put(&v1.join("5/7/raw/11/11.html"), "<p>See attached.</p>");
    put(&v1.join("5/7/raw/11/11_0.py"), "print(1)");
    put(
        &v1.join("5/7/graded/10.json"),
        r#"{"q1": {"rating": "correct", "feedback": "Good.", "chain_of_thought": "…"},
            "style": {"rating": "partial", "feedback": "Name things."}}"#,
    );
    put(
        &v1.join("5/7/graded/11.json"),
        r#"{"q1": {"rating": "sideways"}, "style": {"rating": "correct"}}"#,
    );
    put(
        &v1.join("5/9/config.toml"),
        "[exam]\nkeys = \"exams/keys.toml\"\n",
    );
    put(&v1.join("5/9/raw/10.md"), "answers");
    v1
}

#[test]
fn v1_file_names_map_to_students() {
    assert_eq!(student_of("100572.ipynb"), Some(100_572));
    assert_eq!(student_of("243859_LATE_0.ipynb"), Some(243_859));
    assert_eq!(student_of("415019"), Some(415_019));
    assert_eq!(student_of("md"), None);
    assert_eq!(student_of("12abc.py"), None);
    assert_eq!(
        library_name(Path::new("a/ITCS5153-6-13.toml")),
        "ITCS5153-6-13"
    );
    assert_eq!(
        library_name(Path::new("a/my rubric (v2).toml")),
        "my rubric -v2-"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one end-to-end scenario")]
async fn migrates_a_v1_folder_and_keeps_its_grades() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = v1_folder(dir.path());
    let root = dir.path().join("ws");
    let report = migrate(&v1, &root, false, &|_| {}).await.unwrap();

    // Library, with v1's prompt replacing the new workspace's seeded one.
    let ws = Workspace::open(&root).unwrap();
    assert_eq!(ws.prompt("system").unwrap(), "Grade kindly.");
    assert!(ws.rubric("lab").is_ok());
    assert!(
        report.library.iter().all(|i| i.problems.is_empty()),
        "{:?}",
        report.library
    );
    assert_eq!(
        ws.canvas().unwrap().base_url.as_deref(),
        Some("https://canvas.example.edu")
    );
    assert!(
        !std::fs::read_to_string(root.join("tata.toml"))
            .unwrap()
            .contains("secret")
    );
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.contains("token was not copied"))
    );

    // Course, assignment, settings, layout.
    let course = ws.course(5).unwrap();
    assert_eq!(course.name, "Intro to AI");
    let assignments = ws.assignments(&course).unwrap();
    assert_eq!(assignments.len(), 1, "the exam is skipped");
    let lab = &assignments[0];
    assert_eq!(lab.name, "Lab 1");
    let settings = ws.settings(lab).unwrap();
    assert_eq!(settings.grading.rubric.as_deref(), Some("lab"));
    assert_eq!(settings.grading.prompts, ["system", "lab"]);
    assert_eq!(settings.grading.provider.as_deref(), Some("local"));
    assert_eq!(settings.grading.max_parallel, 2);
    assert_eq!(
        settings.scoring.report_detail,
        tata_core::score::ReportDetail::Slim
    );
    assert!(lab.raw_dir().join("10/10.py").is_file());
    assert!(lab.raw_dir().join("11/submission.html").is_file());
    assert!(lab.raw_dir().join("11/11_0.py").is_file());
    let description = std::fs::read_to_string(lab.dir.join("description.html")).unwrap();
    assert!(description.contains("<h1>Lab 1</h1>"), "{description}");

    // Grades: 10 kept and scored; 11's rating does not fit, so 11 regrades.
    let AssignmentOutcome::Migrated {
        grades,
        regrade,
        students,
        ..
    } = &report.courses[0].assignments[0].outcome
    else {
        panic!("{report:?}");
    };
    assert_eq!((*students, *grades), (2, 1));
    assert_eq!(regrade.iter().map(|(s, _)| *s).collect::<Vec<_>>(), [11]);
    let scored = std::fs::read_to_string(lab.dir.join("scored/10.md")).unwrap();
    assert!(scored.contains("Name things."), "{scored}");
    assert!(matches!(
        &report.courses[0].assignments[1].outcome,
        AssignmentOutcome::Skipped { reason } if reason.contains("exam")
    ));

    // The roster has names from alias.toml.
    let pipeline = Pipeline::open(ws.clone(), Arc::new(EnvSecrets), Source::Cli).unwrap();
    let names: Vec<String> = pipeline
        .store
        .students(5)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert_eq!(names, ["Jane Doe", "Rich Roe"]);
    let subs = pipeline.store.submissions(7).unwrap();
    assert!(subs.iter().all(|s| s.submitted_at.is_some() && !s.missing));
    let listed: Vec<u64> = subs.into_iter().map(|s| s.student_id).collect();
    assert_eq!(
        listed,
        [10, 11],
        "students are listed before the first fetch"
    );

    // A grading run keeps the adopted grade (the model address is unreachable,
    // so only student 11 is attempted, and fails).
    let sink: Sink = Arc::new(|_| {});
    let results = pipeline
        .run_stages(
            &[Stage::Convert, Stage::Grade],
            lab,
            &CancellationToken::new(),
            &sink,
        )
        .await
        .unwrap();
    assert_eq!(results[0].1.cached, 2);
    assert_eq!((results[1].1.cached, results[1].1.failed), (1, 1));

    // Running the migration again changes nothing.
    let again = migrate(&v1, &root, false, &|_| {}).await.unwrap();
    assert!(
        again
            .library
            .iter()
            .all(|i| i.outcome == LibraryOutcome::AlreadyThere)
    );
    assert!(matches!(
        &again.courses[0].assignments[0].outcome,
        AssignmentOutcome::Skipped { reason } if reason.contains("already")
    ));
}

#[tokio::test]
async fn existing_library_items_are_kept_and_v1_versions_renamed() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = v1_folder(dir.path());
    let root = dir.path().join("ws");
    let ws = Workspace::init(&root).unwrap();
    std::fs::write(
        ws.library_path(LibraryKind::Prompt, "system"),
        "My v2 prompt.",
    )
    .unwrap();

    let report = migrate(&v1, &root, false, &|_| {}).await.unwrap();
    assert_eq!(ws.prompt("system").unwrap(), "My v2 prompt.");
    assert_eq!(ws.prompt("system-v1").unwrap(), "Grade kindly.");
    let item = report
        .library
        .iter()
        .find(|i| i.name == "system-v1")
        .unwrap();
    assert_eq!(item.outcome, LibraryOutcome::Renamed);
    let lab = &ws.assignments(&ws.course(5).unwrap()).unwrap()[0];
    assert_eq!(
        ws.settings(lab).unwrap().grading.prompts,
        ["system-v1", "lab-v1"]
    );
}

#[tokio::test]
async fn a_dry_run_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = v1_folder(dir.path());
    let root = dir.path().join("ws");
    let report = migrate(&v1, &root, true, &|_| {}).await.unwrap();
    assert!(!root.exists());
    assert!(report.dry_run);
    assert!(matches!(
        &report.courses[0].assignments[0].outcome,
        AssignmentOutcome::Migrated {
            students: 2,
            files: 3,
            grades: 2,
            ..
        }
    ));
    assert!(matches!(
        migrate(dir.path(), &root, true, &|_| {}).await,
        Err(MigrateError::NotV1(_))
    ));
}
