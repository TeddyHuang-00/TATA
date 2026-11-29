//! Score stage: grades (+ TA overrides) → points and student reports.

use serde_json::json;
use tata_core::{
    rubric::Rubric,
    score::{GradeResponse, ScoreError, ScoreReport, score},
    settings::HookPoint,
    store::Store,
    workspace::Assignment,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Event, ItemStatus, Pipeline, PipelineError, Sink, Stage, Summary, grade::load_grades,
    hooks::HookRunner, report, write_atomic,
};

/// A student's scored grade.
#[derive(Clone, Debug, PartialEq)]
pub struct StudentScore {
    pub student_id: u64,
    pub report: ScoreReport,
    /// Criteria the TA changed by hand.
    pub overridden: Vec<String>,
}

/// Scores one student's grade with the TA's overrides applied.
pub fn score_student(
    store: &Store,
    rubric: &Rubric,
    assignment_id: u64,
    student_id: u64,
    response: &GradeResponse,
) -> Result<Result<StudentScore, ScoreError>, PipelineError> {
    let mut response = response.clone();
    let mut overridden = Vec::new();
    for o in store.overrides(assignment_id, student_id)? {
        if let Some(grade) = response.get_mut(&o.criterion) {
            if let Some(rating) = o.rating {
                grade.rating = rating;
            }
            if let Some(feedback) = o.feedback {
                grade.feedback = Some(feedback);
            }
            overridden.push(o.criterion);
        }
    }
    Ok(score(rubric, &response).map(|report| StudentScore {
        student_id,
        report,
        overridden,
    }))
}

pub(crate) async fn run(
    pipeline: &Pipeline,
    assignment: &Assignment,
    cancel: &CancellationToken,
    sink: &Sink,
) -> Result<Summary, PipelineError> {
    let settings = pipeline.workspace.settings(assignment)?;
    let rubric_name = settings
        .grading
        .rubric
        .as_deref()
        .ok_or_else(|| PipelineError::NotReady(vec!["rubric"]))?;
    let rubric = pipeline.workspace.rubric(rubric_name)?;
    let hooks = HookRunner::new(pipeline.workspace.root(), &settings.hooks)?;
    let grades = load_grades(pipeline, assignment.id)?;
    sink(Event::StageStarted {
        stage: Stage::Score,
        total: grades.len(),
    });
    hooks
        .run(
            HookPoint::BeforeScore,
            json!({"assignment_id": assignment.id, "graded": grades.len()}),
        )
        .await?;

    let style = settings.scoring.output_style;
    let detail = settings.scoring.report_detail;
    let out_dir = assignment.dir.join("scored");
    let names = pipeline.store.students(assignment.course_id)?;
    let mut summary = Summary::default();
    for (student_id, record) in grades {
        if cancel.is_cancelled() {
            summary.cancelled = true;
            break;
        }
        let status = match score_student(
            &pipeline.store,
            &rubric,
            assignment.id,
            student_id,
            &record.response,
        )? {
            Ok(scored) => {
                let title = names
                    .iter()
                    .find(|s| s.id == student_id)
                    .map_or_else(|| student_id.to_string(), |s| s.display_name().to_owned());
                let text = scored.report.render(&title, style, detail);
                write_atomic(
                    &out_dir.join(format!("{student_id}.{}", style.extension())),
                    text.as_bytes(),
                )?;
                ItemStatus::Done {
                    detail: Some(format!(
                        "{:.1}/{:.1}",
                        scored.report.total, scored.report.max
                    )),
                }
            }
            // The rubric changed since grading; regrading will fix it.
            Err(e) => ItemStatus::Failed(format!("{e} — regrade this student")),
        };
        report(sink, &mut summary, Stage::Score, student_id, status);
    }
    hooks
        .run(
            HookPoint::AfterScore,
            json!({"assignment_id": assignment.id, "scored": summary.done,
                   "failed": summary.failed, "cancelled": summary.cancelled}),
        )
        .await?;
    sink(Event::StageFinished {
        stage: Stage::Score,
        summary,
    });
    Ok(summary)
}
