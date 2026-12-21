//! Grading a quiz one question at a time.
//!
//! When a quiz's rubric groups criteria by question (`question = "Q3"`) and
//! its submissions are split into question sections, each answer is graded
//! on its own: only that question's criteria, only that answer, and the
//! reference written for the version the student saw. A blank answer gets the
//! lowest level without asking the model. Each question keeps its own input
//! hash, so a changed answer or key regrades only that question.

use std::collections::{BTreeMap, HashMap};

use tata_core::{
    hash::InputHash,
    provider::Provider,
    quiz::{self, Answers, Key},
    rubric::{Criterion, Rubric},
    score::{CriterionGrade, GradeResponse, NOT_ANSWERED},
    store::Stage as StoreStage,
    workspace::{Assignment, Source},
};
use tata_llm::{GradeInput, Grader, Usage};

use crate::{Pipeline, PipelineError, grade::GradeRecord};

/// One question's share of the rubric, with a grader for it.
pub(crate) struct QuestionJob {
    rubric: Rubric,
    grader: Grader,
    rubric_toml: String,
}

pub(crate) struct QuizJob {
    questions: BTreeMap<String, QuestionJob>,
    /// Criteria outside any question, graded on the whole quiz.
    whole: Option<QuestionJob>,
    key: Key,
}

impl QuizJob {
    /// The per-question plan for a quiz whose rubric groups criteria by
    /// question; `None` otherwise (graded as one piece).
    pub(crate) fn new(
        assignment: &Assignment,
        rubric: &Rubric,
        provider: &Provider,
        api_key: Option<&String>,
    ) -> Result<Option<Self>, PipelineError> {
        if !matches!(assignment.source, Source::Quiz { .. }) {
            return Ok(None);
        }
        let mut by_question: BTreeMap<String, Vec<Criterion>> = BTreeMap::new();
        let mut rest = Vec::new();
        for criterion in &rubric.criteria {
            match criterion.question_label() {
                Some(label) => by_question
                    .entry(label)
                    .or_default()
                    .push(criterion.clone()),
                None => rest.push(criterion.clone()),
            }
        }
        if by_question.is_empty() {
            return Ok(None);
        }
        let job = |criteria: Vec<Criterion>| -> Result<QuestionJob, PipelineError> {
            let rubric = Rubric { criteria };
            Ok(QuestionJob {
                grader: Grader::new(provider.clone(), api_key.cloned(), &rubric)?,
                rubric_toml: rubric.to_toml(),
                rubric,
            })
        };
        let key = Key::read(&assignment.dir).map_err(PipelineError::Reference)?;
        Ok(Some(Self {
            questions: by_question
                .into_iter()
                .map(|(label, criteria)| Ok((label, job(criteria)?)))
                .collect::<Result<_, PipelineError>>()?,
            whole: if rest.is_empty() {
                None
            } else {
                Some(job(rest)?)
            },
            key,
        }))
    }
}

/// What one question needs: its text, its reference, and its hash.
struct Part<'a> {
    label: &'a str,
    job: &'a QuestionJob,
    text: String,
    reference: Option<String>,
    blank: bool,
    hash: String,
}

/// Everything shared by one run, from the student-level job.
pub(crate) struct Shared<'a> {
    pub(crate) system_prompt: &'a str,
    pub(crate) base_hash: &'a str,
}

/// How grading one student's quiz went. The caller records it.
pub(crate) enum Outcome {
    Cached,
    Failed {
        hash: String,
        message: String,
        usage: Usage,
    },
    Graded {
        hash: String,
        response: GradeResponse,
        /// Each question's input hash, by label.
        parts: BTreeMap<String, String>,
        usage: Usage,
    },
}

/// Each question's input and hash for one student, and the student's own
/// hash over all of them.
fn plan<'a>(
    assignment: &Assignment,
    shared: &Shared<'_>,
    quiz_job: &'a QuizJob,
    student_id: u64,
    markdown: &str,
) -> (Vec<Part<'a>>, String) {
    let sections: HashMap<String, String> = quiz::sections(markdown).into_iter().collect();
    let raw = assignment
        .raw_dir()
        .join(student_id.to_string())
        .join(quiz::FILE);
    let answers: Answers = std::fs::read_to_string(&raw)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let answer_of = |label: &str| answers.answers.iter().find(|a| a.slot == label);

    let mut parts: Vec<Part<'_>> = Vec::new();
    for (label, job) in &quiz_job.questions {
        let text = sections.get(label).cloned().unwrap_or_default();
        let answer = answer_of(label);
        let blank = answer.is_none_or(quiz::Answer::is_blank) || text.trim().is_empty();
        let reference = answer.and_then(|a| quiz_job.key.answer_for(label, &a.item_id));
        let hash = InputHash::new()
            .text(shared.base_hash)
            .text("quiz-question-v1")
            .text(label)
            .text(&job.rubric_toml)
            .text(&text)
            .text(reference.as_deref().unwrap_or_default())
            .text(if blank { "blank" } else { "answered" })
            .finish();
        parts.push(Part {
            label,
            job,
            text,
            reference,
            blank,
            hash,
        });
    }
    if let Some(job) = &quiz_job.whole {
        let hash = InputHash::new()
            .text(shared.base_hash)
            .text("quiz-whole-v1")
            .text(&job.rubric_toml)
            .text(markdown)
            .finish();
        parts.push(Part {
            label: "",
            job,
            text: markdown.to_owned(),
            reference: None,
            blank: false,
            hash,
        });
    }
    let mut student_hash = InputHash::new().text("quiz-v1");
    for part in &parts {
        student_hash = student_hash.text(part.label).text(&part.hash);
    }
    let student_hash = student_hash.finish();
    (parts, student_hash)
}

/// The hashes a grade of this student would be stored under: the student's,
/// and each question's (for a grade made elsewhere, such as a migrated one).
pub(crate) fn hashes(
    assignment: &Assignment,
    shared: &Shared<'_>,
    quiz_job: &QuizJob,
    student_id: u64,
    markdown: &str,
) -> (String, BTreeMap<String, String>) {
    let (parts, student_hash) = plan(assignment, shared, quiz_job, student_id, markdown);
    let parts = parts
        .into_iter()
        .map(|p| (p.label.to_owned(), p.hash))
        .collect();
    (student_hash, parts)
}

/// Grades one student question by question.
pub(crate) async fn grade_student(
    pipeline: &Pipeline,
    assignment: &Assignment,
    shared: &Shared<'_>,
    quiz_job: &QuizJob,
    student_id: u64,
    markdown: &str,
    force: bool,
) -> Result<Outcome, PipelineError> {
    let (parts, student_hash) = plan(assignment, shared, quiz_job, student_id, markdown);

    let store = &pipeline.store;
    if !force
        && store
            .cached::<GradeRecord>(assignment.id, student_id, StoreStage::Grade, &student_hash)?
            .is_some()
    {
        return Ok(Outcome::Cached);
    }
    // Questions whose inputs did not change keep their last grade.
    let previous: Option<GradeRecord> = if force {
        None
    } else {
        store
            .stage_results(assignment.id, StoreStage::Grade)?
            .into_iter()
            .find(|r| r.student_id == student_id)
            .and_then(|r| r.outcome.ok())
            .and_then(|v| serde_json::from_value(v).ok())
    };

    let mut response = GradeResponse::new();
    let mut hashes = BTreeMap::new();
    let mut usage = Usage::default();
    for part in &parts {
        let slugs: Vec<String> = part
            .job
            .rubric
            .criteria
            .iter()
            .filter_map(|c| c.slug().ok())
            .collect();
        let kept = previous.as_ref().filter(|p| {
            p.parts.get(part.label) == Some(&part.hash)
                && slugs.iter().all(|s| p.response.contains_key(s))
        });
        if let Some(previous) = kept {
            for slug in &slugs {
                response.insert(slug.clone(), previous.response[slug].clone());
            }
        } else if part.blank {
            for criterion in &part.job.rubric.criteria {
                let lowest = criterion
                    .levels()
                    .first()
                    .map_or_else(String::new, |l| l.label.to_owned());
                response.insert(
                    criterion
                        .slug()
                        .map_err(|e| PipelineError::Reference(e.to_string()))?,
                    CriterionGrade {
                        rating: lowest,
                        feedback: Some(NOT_ANSWERED.to_owned()),
                        chain_of_thought: None,
                        items: Vec::new(),
                    },
                );
            }
        } else {
            let input = GradeInput {
                system_prompt: shared.system_prompt.to_owned(),
                reference: part.reference.clone(),
                student: part.text.clone(),
                images: Vec::new(),
            };
            match part.job.grader.grade(&input).await {
                Ok(output) => {
                    usage += output.usage;
                    response.extend(output.response);
                }
                Err(err) => {
                    return Ok(Outcome::Failed {
                        hash: student_hash,
                        message: if part.label.is_empty() {
                            err.to_string()
                        } else {
                            format!("{}: {err}", part.label)
                        },
                        usage,
                    });
                }
            }
        }
        hashes.insert(part.label.to_owned(), part.hash.clone());
    }
    Ok(Outcome::Graded {
        hash: student_hash,
        response,
        parts: hashes,
        usage,
    })
}
