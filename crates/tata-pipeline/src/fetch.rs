//! Fetch stage: Canvas → `raw/<student>/`.

use tata_canvas::{
    CanvasClient,
    fetch::{FetchEvent, StudentOutcome, fetch_assignment},
};
use tata_core::workspace::Assignment;
use tokio_util::sync::CancellationToken;

use crate::{Event, ItemStatus, Pipeline, PipelineError, Sink, Stage, Summary};

/// Parallel downloads; Canvas throttles aggressive clients.
const CONCURRENCY: usize = 6;

/// A Canvas client from the workspace settings and the stored token.
pub(crate) fn client(pipeline: &Pipeline) -> Result<CanvasClient, PipelineError> {
    let base = pipeline
        .workspace
        .canvas()?
        .base_url
        .ok_or_else(|| PipelineError::CanvasSetup("add your Canvas address".to_owned()))?;
    let token = pipeline.secrets.canvas_token().ok_or_else(|| {
        PipelineError::CanvasSetup(crate::missing_canvas_token(
            pipeline.secrets.as_ref(),
            "add your Canvas access token",
        ))
    })?;
    CanvasClient::new(&base, &token).map_err(|e| PipelineError::CanvasSetup(e.to_string()))
}

pub(crate) async fn run(
    pipeline: &Pipeline,
    assignment: &Assignment,
    cancel: &CancellationToken,
    sink: &Sink,
) -> Result<Summary, PipelineError> {
    let client = client(pipeline)?;
    let mut summary = Summary::default();
    let counted = std::sync::Mutex::new(Summary::default());
    let result = fetch_assignment(
        &client,
        &pipeline.store,
        assignment,
        CONCURRENCY,
        cancel,
        |event| match event {
            FetchEvent::Listed { total } => sink(Event::StageStarted {
                stage: Stage::Fetch,
                total,
            }),
            FetchEvent::Student {
                student_id,
                outcome,
                ..
            } => {
                let status = match outcome {
                    StudentOutcome::Downloaded { files } => ItemStatus::Done {
                        detail: Some(format!("{files} file(s)")),
                    },
                    StudentOutcome::Unchanged => ItemStatus::Cached,
                    StudentOutcome::NoSubmission => ItemStatus::Skipped("no submission".to_owned()),
                    StudentOutcome::Failed(message) => ItemStatus::Failed(message),
                };
                if let Ok(mut c) = counted.lock() {
                    c.count(&status);
                }
                sink(Event::Item {
                    stage: Stage::Fetch,
                    student_id,
                    status,
                });
            }
        },
    )
    .await?;
    if let Ok(c) = counted.lock() {
        summary = *c;
    }
    summary.cancelled = result.cancelled;
    if result.kept_existing {
        sink(Event::Notice {
            stage: Stage::Fetch,
            message: "Canvas listed no submissions; existing files were kept.".to_owned(),
        });
    }
    if result.quiz {
        sink(Event::Notice {
            stage: Stage::Fetch,
            message: "Read who took the quiz. Its answers come from the quiz's Student Analysis \
                      report: import it with `tata quiz import` or Import quiz report."
                .to_owned(),
        });
    }
    if result.removed > 0 {
        sink(Event::Notice {
            stage: Stage::Fetch,
            message: format!("Removed {} withdrawn submission(s).", result.removed),
        });
    }
    sink(Event::StageFinished {
        stage: Stage::Fetch,
        summary,
    });
    Ok(summary)
}
