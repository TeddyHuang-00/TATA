//! Grade stage: `processed/<student>.md` (+ images) → grades in the store.

use std::{path::Path, sync::Arc};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tata_convert::{Format, Options, convert_file, ungradable};
use tata_core::{
    hash::InputHash,
    rubric::Rubric,
    score::GradeResponse,
    settings::{HookPoint, Settings},
    store::Stage as StoreStage,
    workspace::Assignment,
};
use tata_llm::{GradeInput, Grader, ImageInput, Usage};
use tokio_util::sync::CancellationToken;

use crate::{
    Event, GradeScope, ItemStatus, Pipeline, PipelineError, Sink, Stage, Summary,
    hooks::HookRunner, io_err, processed_files, report,
};

/// What the store remembers about a grading run.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct GradeRecord {
    pub response: GradeResponse,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    #[serde(default)]
    pub images_dropped: usize,
    /// For a quiz graded per question: each question's input hash, so an
    /// unchanged question keeps its grade.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub parts: std::collections::BTreeMap<String, String>,
}

/// Everything shared by all students of one grading run.
struct Job {
    rubric: Rubric,
    grader: Grader,
    system_prompt: String,
    reference: Option<String>,
    visual: bool,
    hooks: HookRunner,
    /// Hash of the shared inputs; each student adds their own files.
    base_hash: String,
    /// A quiz whose rubric groups criteria by question: graded per question.
    quiz: Option<crate::quiz::QuizJob>,
}

pub(crate) async fn run(
    pipeline: &Pipeline,
    assignment: &Assignment,
    scope: GradeScope,
    cancel: &CancellationToken,
    sink: &Sink,
) -> Result<Summary, PipelineError> {
    let mut students = processed_files(assignment);
    if let Some(unknown) = scope
        .students
        .iter()
        .find(|id| !students.iter().any(|(s, _)| s == *id))
    {
        return Err(PipelineError::NoSubmission(*unknown));
    }
    if !scope.students.is_empty() {
        students.retain(|(id, _)| scope.students.contains(id));
    }
    if scope.unscored {
        let graded: std::collections::HashSet<u64> = pipeline
            .store
            .stage_results(assignment.id, StoreStage::Grade)?
            .into_iter()
            .filter(|r| r.outcome.is_ok())
            .map(|r| r.student_id)
            .collect();
        students.retain(|(id, _)| !graded.contains(id));
    }
    let settings = pipeline.workspace.settings(assignment)?;
    let job = Arc::new(prepare(pipeline, assignment, &settings)?);
    sink(Event::StageStarted {
        stage: Stage::Grade,
        total: students.len(),
    });
    job.hooks
        .run(
            HookPoint::BeforeGrade,
            json!({"assignment_id": assignment.id, "students": students.len()}),
        )
        .await?;

    let mut summary = Summary::default();
    let mut usage = Usage::default();
    let parallel = settings.grading.max_parallel.max(1) as usize;
    let mut results = futures::stream::iter(students)
        .map(|(student_id, path)| {
            let job = Arc::clone(&job);
            let force = scope.force || scope.students.contains(&student_id);
            async move {
                if cancel.is_cancelled() {
                    return None;
                }
                let result = grade_one(pipeline, assignment, &job, student_id, &path, force).await;
                Some((student_id, result))
            }
        })
        .buffer_unordered(parallel);
    while let Some(result) = results.next().await {
        let Some((student_id, result)) = result else {
            continue;
        };
        let status = match result {
            Ok((status, used)) => {
                usage += used;
                status
            }
            Err(e) => ItemStatus::Failed(e.to_string()),
        };
        report(sink, &mut summary, Stage::Grade, student_id, status);
    }
    summary.cancelled = cancel.is_cancelled();

    if usage.prompt_tokens > 0 {
        sink(Event::Notice {
            stage: Stage::Grade,
            message: format!(
                "Used {} prompt + {} completion tokens.",
                usage.prompt_tokens, usage.completion_tokens
            ),
        });
    }
    job.hooks
        .run(
            HookPoint::AfterGrade,
            json!({"assignment_id": assignment.id, "graded": summary.done,
                   "failed": summary.failed, "cancelled": summary.cancelled}),
        )
        .await?;
    sink(Event::StageFinished {
        stage: Stage::Grade,
        summary,
    });
    Ok(summary)
}

fn prepare(
    pipeline: &Pipeline,
    assignment: &Assignment,
    settings: &Settings,
) -> Result<Job, PipelineError> {
    let missing = settings.missing_for_grading();
    if !missing.is_empty() {
        return Err(PipelineError::NotReady(missing));
    }
    let g = &settings.grading;
    let ws = &pipeline.workspace;
    let rubric_name = g.rubric.as_deref().unwrap_or_default();
    let rubric = ws.rubric(rubric_name)?;
    let provider = ws.provider(g.provider.as_deref().unwrap_or_default())?;
    let prompts = g
        .prompts
        .iter()
        .map(|name| ws.prompt(name))
        .collect::<Result<Vec<_>, _>>()?;
    let system_prompt = prompts
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let reference = g
        .reference_file
        .as_deref()
        .map(|rel| {
            let path = assignment.dir.join(rel);
            convert_file(&path, Options::default())
                .map(|c| c.markdown)
                .map_err(|e| PipelineError::Reference(e.to_string()))
        })
        .transpose()?;
    let hooks = HookRunner::new(ws.root(), &settings.hooks)?;

    let mut base = InputHash::new()
        .text("grade-v1")
        .text(&rubric.to_toml())
        .text(&system_prompt)
        .text(reference.as_deref().unwrap_or_default())
        .text(&provider.base_url)
        .text(&provider.model)
        .text(&format!("{:?}{:?}", provider.mode, provider.temperature))
        .text(&settings.processing.visual_evaluation.to_string());
    for script in hooks
        .scripts(HookPoint::BeforeGradeSubmission)
        .iter()
        .chain(hooks.scripts(HookPoint::AfterGradeSubmission))
    {
        base = base
            .file(&pipeline.digests, script)
            .map_err(io_err(script))?;
    }

    let key = pipeline.secrets.provider_key(&provider);
    let quiz = crate::quiz::QuizJob::new(assignment, &rubric, &provider, key.as_ref())?;
    Ok(Job {
        quiz,
        grader: Grader::new(provider, key, &rubric)?,
        rubric,
        system_prompt,
        reference,
        visual: settings.processing.visual_evaluation,
        hooks,
        base_hash: base.finish(),
    })
}

fn student_images(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut images: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    // Page renders first (they carry the most text), then figures.
    images.sort_by_key(|p| {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        (!name.contains("_p"), natural_key(&name))
    });
    images
}

/// Sort key that orders `x_p2` before `x_p10`.
fn natural_key(name: &str) -> Vec<(String, u64)> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut digits = String::new();
    for ch in name.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch);
        } else {
            if !digits.is_empty() {
                parts.push((std::mem::take(&mut text), digits.parse().unwrap_or(0)));
                digits.clear();
            }
            text.push(ch);
        }
    }
    parts.push((text, digits.parse().unwrap_or(0)));
    parts
}

/// MIME for one image file: by extension, else by magic bytes (extensionless
/// uploads); the grader drops images whose MIME it does not know.
fn mime_of(path: &Path, bytes: &[u8]) -> String {
    let named = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("png") => Some("image/png"),
        _ => None,
    };
    named
        .or_else(|| match Format::sniff(bytes) {
            Some(Format::Image(mime)) => Some(mime),
            _ => None,
        })
        .unwrap_or("application/octet-stream")
        .to_owned()
}

/// The input hash of one student's grade, and the images sent with it.
fn student_hash(
    pipeline: &Pipeline,
    assignment: &Assignment,
    job: &Job,
    student_id: u64,
    markdown_path: &Path,
) -> Result<(String, Vec<std::path::PathBuf>), PipelineError> {
    let images = if job.visual {
        student_images(&assignment.screenshots_dir().join(student_id.to_string()))
    } else {
        Vec::new()
    };
    let mut hash = InputHash::new()
        .text(&job.base_hash)
        .file(&pipeline.digests, markdown_path)
        .map_err(io_err(markdown_path))?;
    for image in &images {
        hash = hash.file(&pipeline.digests, image).map_err(io_err(image))?;
    }
    Ok((hash.finish(), images))
}

/// What happened to grades offered to [`adopt`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Adopted {
    pub adopted: usize,
    /// Students whose grade was not taken, and why.
    pub rejected: Vec<(u64, String)>,
}

/// Records grades made elsewhere (e.g. by TATA v1) as current for the
/// assignment's present rubric, prompts, model, and converted text, so the
/// next run keeps them instead of grading again. A grade is taken only if it
/// scores against the rubric, the student has converted text, and the student
/// has no grade of their own yet.
pub(crate) fn adopt(
    pipeline: &Pipeline,
    assignment: &Assignment,
    grades: impl IntoIterator<Item = (u64, GradeResponse)>,
) -> Result<Adopted, PipelineError> {
    let settings = pipeline.workspace.settings(assignment)?;
    let job = prepare(pipeline, assignment, &settings)?;
    let already: std::collections::HashSet<u64> = pipeline
        .store
        .stage_results(assignment.id, StoreStage::Grade)?
        .into_iter()
        .filter(|r| r.outcome.is_ok())
        .map(|r| r.student_id)
        .collect();
    let mut out = Adopted::default();
    for (student_id, response) in grades {
        let path = assignment.processed_dir().join(format!("{student_id}.md"));
        let reason = if already.contains(&student_id) {
            Some("already graded here".to_owned())
        } else if !path.is_file() {
            Some("no converted submission".to_owned())
        } else {
            tata_core::score::score(&job.rubric, &response)
                .err()
                .map(|e| format!("does not fit the rubric: {e}"))
        };
        if let Some(reason) = reason {
            out.rejected.push((student_id, reason));
            continue;
        }
        let (hash, parts) = if let Some(quiz) = &job.quiz {
            let markdown = std::fs::read_to_string(&path).map_err(io_err(&path))?;
            let shared = crate::quiz::Shared {
                system_prompt: &job.system_prompt,
                base_hash: &job.base_hash,
            };
            crate::quiz::hashes(assignment, &shared, quiz, student_id, &markdown)
        } else {
            let (hash, _) = student_hash(pipeline, assignment, &job, student_id, &path)?;
            (hash, std::collections::BTreeMap::new())
        };
        let record = GradeRecord {
            response,
            prompt_tokens: 0,
            completion_tokens: 0,
            images_dropped: 0,
            parts,
        };
        pipeline
            .store
            .record_ok(assignment.id, student_id, StoreStage::Grade, &hash, &record)?;
        out.adopted += 1;
    }
    Ok(out)
}

async fn grade_one(
    pipeline: &Pipeline,
    assignment: &Assignment,
    job: &Job,
    student_id: u64,
    markdown_path: &Path,
    force: bool,
) -> Result<(ItemStatus, Usage), PipelineError> {
    let student = std::fs::read_to_string(markdown_path).map_err(io_err(markdown_path))?;
    if let Some(quiz) = &job.quiz {
        return grade_quiz(pipeline, assignment, job, quiz, student_id, &student, force).await;
    }
    let (hash, images) = student_hash(pipeline, assignment, job, student_id, markdown_path)?;
    // A stub from a failed conversion has nothing to grade; a 0 with invented
    // feedback would hide the real problem.
    if images.is_empty()
        && let Some(reason) = ungradable(&student)
    {
        // Record the refusal so status shows a failure and the previous grade
        // stops counting as current.
        let message = format!("student {student_id}: {reason}");
        pipeline.store.record_error(
            assignment.id,
            student_id,
            StoreStage::Grade,
            &hash,
            &message,
        )?;
        return Ok((ItemStatus::Failed(message), Usage::default()));
    }
    let cached: Option<GradeRecord> = if force {
        None
    } else {
        pipeline
            .store
            .cached(assignment.id, student_id, StoreStage::Grade, &hash)?
    };
    if cached.is_some() {
        return Ok((ItemStatus::Cached, Usage::default()));
    }

    let mut input = GradeInput {
        system_prompt: job.system_prompt.clone(),
        reference: job.reference.clone(),
        student,
        images: images
            .iter()
            .filter_map(|p| {
                let bytes = std::fs::read(p).ok()?;
                Some(ImageInput {
                    mime: mime_of(p, &bytes),
                    bytes,
                })
            })
            .collect(),
    };
    apply_before_hook(job, assignment.id, student_id, &mut input).await?;

    let output = match job.grader.grade(&input).await {
        Ok(output) => output,
        Err(err) => {
            let message = err.to_string();
            pipeline.store.record_error(
                assignment.id,
                student_id,
                StoreStage::Grade,
                &hash,
                &message,
            )?;
            return Ok((ItemStatus::Failed(message), Usage::default()));
        }
    };

    let response = apply_after_hook(job, assignment.id, student_id, output.response).await?;

    let detail = tata_core::score::score(&job.rubric, &response)
        .ok()
        .map(|r| format!("{:.1}/{:.1}", r.total, r.max));
    let record = GradeRecord {
        response,
        prompt_tokens: output.usage.prompt_tokens,
        completion_tokens: output.usage.completion_tokens,
        images_dropped: output.images_dropped,
        parts: std::collections::BTreeMap::new(),
    };
    pipeline
        .store
        .record_ok(assignment.id, student_id, StoreStage::Grade, &hash, &record)?;
    Ok((ItemStatus::Done { detail }, output.usage))
}

/// A quiz graded per question (see [`crate::quiz`]), recorded like any grade.
async fn grade_quiz(
    pipeline: &Pipeline,
    assignment: &Assignment,
    job: &Job,
    quiz: &crate::quiz::QuizJob,
    student_id: u64,
    markdown: &str,
    force: bool,
) -> Result<(ItemStatus, Usage), PipelineError> {
    use crate::quiz::Outcome;
    let shared = crate::quiz::Shared {
        system_prompt: &job.system_prompt,
        base_hash: &job.base_hash,
    };
    let outcome = crate::quiz::grade_student(
        pipeline, assignment, &shared, quiz, student_id, markdown, force,
    )
    .await?;
    let store = &pipeline.store;
    match outcome {
        Outcome::Cached => Ok((ItemStatus::Cached, Usage::default())),
        Outcome::Failed {
            hash,
            message,
            usage,
        } => {
            let message = format!("student {student_id}: {message}");
            store.record_error(
                assignment.id,
                student_id,
                StoreStage::Grade,
                &hash,
                &message,
            )?;
            Ok((ItemStatus::Failed(message), usage))
        }
        Outcome::Graded {
            hash,
            response,
            parts,
            usage,
        } => {
            let response = apply_after_hook(job, assignment.id, student_id, response).await?;
            let detail = tata_core::score::score(&job.rubric, &response)
                .ok()
                .map(|r| format!("{:.1}/{:.1}", r.total, r.max));
            let record = GradeRecord {
                response,
                prompt_tokens: usage.prompt_tokens,
                completion_tokens: usage.completion_tokens,
                images_dropped: 0,
                parts,
            };
            store.record_ok(assignment.id, student_id, StoreStage::Grade, &hash, &record)?;
            Ok((ItemStatus::Done { detail }, usage))
        }
    }
}

/// Lets `before_grade_submission` hooks rewrite the model input.
async fn apply_before_hook(
    job: &Job,
    assignment_id: u64,
    student_id: u64,
    input: &mut GradeInput,
) -> Result<(), PipelineError> {
    if job
        .hooks
        .scripts(HookPoint::BeforeGradeSubmission)
        .is_empty()
    {
        return Ok(());
    }
    let payload = job
        .hooks
        .run(
            HookPoint::BeforeGradeSubmission,
            json!({"assignment_id": assignment_id, "student_id": student_id,
                   "student_text": input.student, "reference_text": input.reference,
                   "system_prompt": input.system_prompt}),
        )
        .await?;
    if let Some(text) = payload.get("student_text").and_then(|v| v.as_str()) {
        text.clone_into(&mut input.student);
    }
    if let Some(text) = payload.get("system_prompt").and_then(|v| v.as_str()) {
        text.clone_into(&mut input.system_prompt);
    }
    if let Some(text) = payload.get("reference_text").and_then(|v| v.as_str()) {
        input.reference = Some(text.to_owned());
    }
    Ok(())
}

/// Lets `after_grade_submission` hooks rewrite the model's result.
async fn apply_after_hook(
    job: &Job,
    assignment_id: u64,
    student_id: u64,
    response: GradeResponse,
) -> Result<GradeResponse, PipelineError> {
    if job
        .hooks
        .scripts(HookPoint::AfterGradeSubmission)
        .is_empty()
    {
        return Ok(response);
    }
    let payload = job
        .hooks
        .run(
            HookPoint::AfterGradeSubmission,
            json!({"assignment_id": assignment_id, "student_id": student_id, "result": response}),
        )
        .await?;
    payload.get("result").map_or_else(
        || Ok(response),
        |result| {
            serde_json::from_value(result.clone()).map_err(|e| {
                PipelineError::Reference(format!(
                    "after_grade_submission hook returned an invalid result: {e}"
                ))
            })
        },
    )
}

/// The latest successful grade of every student (fresh or not).
pub fn load_grades(
    pipeline: &Pipeline,
    assignment_id: u64,
) -> Result<Vec<(u64, GradeRecord)>, PipelineError> {
    // Hash-blind: a grade whose submission changed after grading is used as-is
    // by score/publish/export.
    Ok(pipeline
        .store
        .stage_results(assignment_id, StoreStage::Grade)?
        .into_iter()
        .filter_map(|r| {
            let value = r.outcome.ok()?;
            Some((r.student_id, serde_json::from_value(value).ok()?))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_sort_pages_first_then_naturally() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "a_fig1.png",
            "r_p10.png",
            "r_p2.png",
            "a_fig10.png",
            "a_fig2.png",
        ] {
            std::fs::write(dir.path().join(name), "x").unwrap();
        }
        let names: Vec<_> = student_images(dir.path())
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "r_p2.png",
                "r_p10.png",
                "a_fig1.png",
                "a_fig2.png",
                "a_fig10.png"
            ]
        );
    }

    #[test]
    fn extensionless_images_get_their_mime_from_bytes() {
        let png = b"\x89PNG\r\n\x1a\nrest";
        let jpeg = b"\xFF\xD8\xFF\xE0rest";
        assert_eq!(mime_of(Path::new("shots/390029"), png), "image/png");
        assert_eq!(mime_of(Path::new("shots/390029"), jpeg), "image/jpeg");
        assert_eq!(mime_of(Path::new("shots/a.webp"), b"RIFF"), "image/webp");
        assert_eq!(
            mime_of(Path::new("shots/a.bin"), b"nope"),
            "application/octet-stream"
        );
    }
}
