//! Convert stage: `raw/<student>/` → `processed/<student>.md` (+ images).

use std::{path::Path, sync::Arc};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tata_convert::{Format, Image, Options, convert_submission, render, ungradable};
use tata_core::{
    hash::InputHash,
    settings::{HookPoint, Settings},
    store::Stage as StoreStage,
    workspace::Assignment,
};
use tokio_util::sync::CancellationToken;

use crate::{
    Event, ItemStatus, Pipeline, PipelineError, Sink, Stage, Summary, hooks::HookRunner, io_err,
    report, student_dirs, write_atomic,
};

/// Bump when converter output changes so every submission reconverts.
const CONVERTER_VERSION: &str = "convert-v2";

/// What the store remembers about a conversion.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ConvertRecord {
    pub chars: usize,
    pub images: usize,
    pub warnings: Vec<String>,
}

pub(crate) async fn run(
    pipeline: &Pipeline,
    assignment: &Assignment,
    cancel: &CancellationToken,
    sink: &Sink,
) -> Result<Summary, PipelineError> {
    let settings = pipeline.workspace.settings(assignment)?;
    let hooks = Arc::new(HookRunner::new(pipeline.workspace.root(), &settings.hooks)?);
    let students = student_dirs(&assignment.raw_dir());
    sink(Event::StageStarted {
        stage: Stage::Convert,
        total: students.len(),
    });
    hooks
        .run(
            HookPoint::BeforePreprocess,
            json!({"assignment_id": assignment.id, "students": students.len()}),
        )
        .await?;

    remove_stale_outputs(assignment, &students)?;

    let workers = std::thread::available_parallelism().map_or(4, usize::from);
    let mut summary = Summary::default();
    let mut results = futures::stream::iter(students)
        .map(|(student_id, dir)| {
            let hooks = Arc::clone(&hooks);
            let settings = settings.clone();
            async move {
                if cancel.is_cancelled() {
                    return None;
                }
                let status = convert_one(pipeline, assignment, &settings, &hooks, student_id, &dir)
                    .await
                    .unwrap_or_else(|e| ItemStatus::Failed(e.to_string()));
                Some((student_id, status))
            }
        })
        .buffer_unordered(workers);
    while let Some(result) = results.next().await {
        if let Some((student_id, status)) = result {
            report(sink, &mut summary, Stage::Convert, student_id, status);
        }
    }
    summary.cancelled = cancel.is_cancelled();

    hooks
        .run(
            HookPoint::AfterPreprocess,
            json!({"assignment_id": assignment.id, "converted": summary.done,
                   "failed": summary.failed, "cancelled": summary.cancelled}),
        )
        .await?;
    sink(Event::StageFinished {
        stage: Stage::Convert,
        summary,
    });
    Ok(summary)
}

fn input_hash(
    pipeline: &Pipeline,
    settings: &Settings,
    hooks: &HookRunner,
    dir: &Path,
) -> Result<String, PipelineError> {
    let p = &settings.processing;
    let mut hash = InputHash::new().text(CONVERTER_VERSION).text(&format!(
        "{}{}{}",
        p.remove_base64_images, p.visual_evaluation, p.clean_html
    ));
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    for file in files
        .iter()
        .chain(hooks.scripts(HookPoint::AfterPreprocessFile))
    {
        hash = hash
            .text(&file.file_name().unwrap_or_default().to_string_lossy())
            .file(&pipeline.digests, file)
            .map_err(io_err(file))?;
    }
    Ok(hash.finish())
}

async fn convert_one(
    pipeline: &Pipeline,
    assignment: &Assignment,
    settings: &Settings,
    hooks: &HookRunner,
    student_id: u64,
    dir: &Path,
) -> Result<ItemStatus, PipelineError> {
    let hash = input_hash(pipeline, settings, hooks, dir)?;
    let output = assignment.processed_dir().join(format!("{student_id}.md"));
    let cached: Option<ConvertRecord> =
        pipeline
            .store
            .cached(assignment.id, student_id, StoreStage::Convert, &hash)?;
    if cached.is_some() && output.is_file() {
        return Ok(ItemStatus::Cached);
    }

    let options = Options {
        remove_base64_images: settings.processing.remove_base64_images,
    };
    let visual = settings.processing.visual_evaluation;
    let source = dir.to_owned();
    let converted = tokio::task::spawn_blocking(move || {
        let mut converted = convert_submission(&source, options)?;
        if visual {
            add_page_images(&mut converted, &source);
        }
        Ok::<_, tata_convert::ConvertError>(converted)
    })
    .await
    .map_err(|e| PipelineError::Reference(format!("converter crashed: {e}")))?;

    let mut converted = match converted {
        Ok(c) => c,
        Err(err) => {
            let message = err.to_string();
            pipeline.store.record_error(
                assignment.id,
                student_id,
                StoreStage::Convert,
                &hash,
                &message,
            )?;
            return Ok(ItemStatus::Failed(message));
        }
    };

    let payload = hooks
        .run(
            HookPoint::AfterPreprocessFile,
            json!({"assignment_id": assignment.id, "student_id": student_id,
                   "markdown": converted.markdown}),
        )
        .await?;
    if let Some(markdown) = payload.get("markdown").and_then(|m| m.as_str()) {
        markdown.clone_into(&mut converted.markdown);
    }

    // An image-only document (e.g. a scan) is still gradeable from its page
    // renders; text-only stubs are not.
    if let Some(status) =
        refuse_ungradable(pipeline, assignment, student_id, &hash, &output, &converted)?
    {
        return Ok(status);
    }

    write_atomic(&output, converted.markdown.as_bytes())?;
    write_images(
        &assignment.screenshots_dir().join(student_id.to_string()),
        &converted.images,
    )?;
    let record = ConvertRecord {
        chars: converted.markdown.chars().count(),
        images: converted.images.len(),
        warnings: converted.warnings,
    };
    pipeline.store.record_ok(
        assignment.id,
        student_id,
        StoreStage::Convert,
        &hash,
        &record,
    )?;
    let detail = match (record.images, record.warnings.len()) {
        (0, 0) => None,
        (images, 0) => Some(format!("{images} image(s)")),
        (_, warnings) => Some(format!("{warnings} warning(s)")),
    };
    Ok(ItemStatus::Done { detail })
}

/// Adds one page render per page for every file (visual evaluation only).
/// Without LibreOffice, Office files keep only their embedded figures, with a
/// warning instead of failing the stage.
fn add_page_images(converted: &mut tata_convert::Converted, dir: &Path) {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    files.sort();
    for file in files {
        let name = file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match render::page_images(&file) {
            // No pages for an Office file means LibreOffice is missing or
            // failed; no probing needed, the outcome says so.
            Ok(pages)
                if pages.is_empty()
                    && matches!(Format::detect(&file), Some(Format::Docx | Format::Pptx)) =>
            {
                converted.warnings.push(format!(
                    "{name}: page images unavailable (LibreOffice/soffice is not installed); \
                     only embedded figures are available"
                ));
            }
            Ok(pages) => converted.images.extend(pages),
            Err(e) => converted
                .warnings
                .push(format!("{name}: page images unavailable ({e})")),
        }
    }
}

/// Fails the item when a text-only conversion has nothing to grade, and drops
/// any earlier output so grade cannot pick up the stale document.
fn refuse_ungradable(
    pipeline: &Pipeline,
    assignment: &Assignment,
    student_id: u64,
    hash: &str,
    output: &Path,
    converted: &tata_convert::Converted,
) -> Result<Option<ItemStatus>, PipelineError> {
    if !converted.images.is_empty() {
        return Ok(None);
    }
    let Some(reason) = ungradable(&converted.markdown) else {
        return Ok(None);
    };
    let message = format!("student {student_id}: {reason}");
    pipeline.store.record_error(
        assignment.id,
        student_id,
        StoreStage::Convert,
        hash,
        &message,
    )?;
    // The old grade was made from text this student no longer has; keeping it
    // would let publish send a score for a submission that failed to convert.
    pipeline
        .store
        .invalidate(assignment.id, StoreStage::Grade, Some(student_id))?;
    if output.is_file() {
        std::fs::remove_file(output).map_err(io_err(output))?;
    }
    Ok(Some(ItemStatus::Failed(message)))
}

/// Replaces a student's image folder with `images`.
fn write_images(dir: &Path, images: &[Image]) -> Result<(), PipelineError> {
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(io_err(dir))?;
    }
    for image in images {
        write_atomic(&dir.join(&image.name), &image.bytes)?;
    }
    Ok(())
}

/// Drops processed output of students whose raw folder is gone.
fn remove_stale_outputs(
    assignment: &Assignment,
    students: &[(u64, std::path::PathBuf)],
) -> Result<(), PipelineError> {
    for (student_id, path) in crate::processed_files(assignment) {
        if students.iter().all(|(id, _)| *id != student_id) {
            std::fs::remove_file(&path).map_err(io_err(&path))?;
            let shots = assignment.screenshots_dir().join(student_id.to_string());
            if shots.exists() {
                std::fs::remove_dir_all(&shots).map_err(io_err(&shots))?;
            }
        }
    }
    Ok(())
}
