//! Drafting a rubric from an assignment description.
//!
//! The output shape is fixed, so this uses rstructor's derive-based
//! extraction (unlike grading, whose schema depends on the rubric). Two calls,
//! as in the Python version: first a narrow audit of values the assignment
//! leaves open (a weak model answers that factual question correctly even
//! when it would assume such a value while writing a rubric), then the rubric
//! itself with the audit's findings stated as facts. Every criterion uses the
//! ternary scale with standard grading; the model only writes names,
//! descriptions, and points.

use std::fmt::Write as _;

use rstructor::{Instructor, OpenAIClient, RequestExt};
use serde::{Deserialize, Serialize};
use tata_core::{
    provider::Provider,
    rubric::{Criterion, Grading, RatingScale, Rubric},
};

const PARAMETER_PROMPT: &str = "You are a meticulous reader of university assignment \
descriptions. The questions in an assignment depend on parameters such as a start or goal \
node, a dataset, a column, a scenario, an example, or a threshold. List every such parameter \
that the assignment text does NOT state. A parameter counts as stated only when you can quote \
the text that fixes it (including any graph, figure, or table in the assignment); if no quote \
fixes its value, it is not stated. Output one short line per unstated parameter: the parameter \
name, then either the quote that mentions it without fixing it or \"NOT STATED\" when the text \
never mentions it. List only parameters the assignment's questions depend on; an empty list is \
correct when the assignment fixes every value they need.";

const RUBRIC_PROMPT: &str = "You are a teaching assistant for a university course. Given an \
assignment description, design a grading rubric that an automated grader can apply to every \
student submission.

Each criterion has:
- name: short, distinctive criterion name.
- desc: a precise, self-contained evaluation instruction describing what a correct, a partially \
correct, and an incorrect answer look like, without points or deductions. Specific enough that a \
grader can locate the relevant part of an answer. The highest level must be reachable by any \
reasonable attempt that meets the requirement, even if it differs from a reference in approach, \
structure, or naming. The correct level is a single condition, never a list of independent \
requirements joined by \"and\". Never require anything the assignment did not ask for: no \
justification, explanation, comparison, trace, or shown work, and no specific path, count, or \
value when the question only asks which one or whether. The partial level names the concrete \
error in the assignment's own terms, never a shortfall in explanation, formatting, or \
completeness. At most four sentences. If the assignment does not fix a value the criterion \
depends on (a start or goal node, a dataset, a column, a scenario, a threshold), never assume \
one: grade the student's own stated choice instead.
- pts: a positive number of points.

Worked example: for \"What is the total cost of the cheapest route from A to G?\" a correct \
desc is \"States the total cost is 7.\"; \"Accumulates the per-edge costs, compares the \
alternative routes, and traces the frontier\" is wrong because it demands work the question \
never asked for.

Rules:
- Cover every major requirement the assignment states, with at least one criterion; add nothing \
it does not require and do not nitpick details it does not mention.
- Read every requirement the most natural, lenient way a student would and accept any \
reasonable way of satisfying it; when the assignment does not specify how (tool, format, order, \
naming, exact count), do not require a specific choice.
- Do not invent numeric thresholds or structural requirements; \"multiple\" means two or more.
- If the assignment includes a rubric table (criterion names with points), use exactly those \
names and points.
- Prefer fewer, broader criteria (typically 3–10) over many overlapping ones.
- Points across all criteria sum to the assignment total (100 unless the assignment states \
otherwise).";

#[derive(Debug, Deserialize, Instructor, Serialize)]
#[llm(description = "Parameters the assignment's questions depend on but never fix.")]
struct UnstatedParameters {
    #[llm(
        description = "One short line per unstated parameter, e.g. 'Start node: NOT STATED'. \
                         Empty when the assignment fixes every value its questions need."
    )]
    unstated_parameters: Vec<String>,
}

#[derive(Debug, Deserialize, Instructor, Serialize)]
#[llm(description = "One rubric criterion.")]
struct DraftCriterion {
    #[llm(description = "Short, distinctive criterion name.")]
    name: String,
    #[llm(
        description = "Evaluation instruction describing correct, partial, and incorrect answers."
    )]
    desc: String,
    #[llm(description = "Positive number of points for this criterion.")]
    pts: f64,
}

#[derive(Debug, Deserialize, Instructor, Serialize)]
#[llm(description = "A grading rubric.")]
struct DraftRubric {
    #[llm(description = "The criteria, in the order a grader should check them.")]
    criterion: Vec<DraftCriterion>,
}

#[derive(Debug, thiserror::Error)]
pub enum RubricGenError {
    #[error("the model call failed: {0}")]
    Llm(String),
    #[error("the drafted rubric is not usable: {0}")]
    Invalid(String),
}

/// The draft plus what the audit found the assignment leaves open.
#[derive(Clone, Debug)]
pub struct Draft {
    pub rubric: Rubric,
    pub unstated: Vec<String>,
}

fn client(provider: &Provider, api_key: Option<String>) -> Result<OpenAIClient, RubricGenError> {
    // Keyless local servers: rstructor's local constructor sends no auth
    // header.
    let base = api_key
        .filter(|k| !k.trim().is_empty())
        .map_or_else(OpenAIClient::ollama, OpenAIClient::new)
        .map_err(|e| RubricGenError::Llm(e.to_string()))?;
    // Same budget as grading: a slow local model gets ten minutes per call,
    // and one retry for transient errors rather than rstructor's default
    // three (a stalled server once took 22 minutes to report a timeout).
    let client = base
        .base_url(provider.base_url.trim_end_matches('/'))
        .model(provider.model.as_str())
        .timeout(crate::grader::REQUEST_TIMEOUT)
        .max_retries(1);
    #[allow(clippy::cast_possible_truncation)]
    Ok(match provider.temperature {
        Some(t) => client.temperature(t as f32),
        None => client,
    })
}

/// Drafts a rubric for `assignment` (Markdown instructions) with `provider`.
pub async fn draft_rubric(
    provider: &Provider,
    api_key: Option<String>,
    assignment: &str,
) -> Result<Draft, RubricGenError> {
    let client = client(provider, api_key)?;
    let prompt = format!("Assignment Description:\n{assignment}");
    let audit: UnstatedParameters = client
        .with_system(PARAMETER_PROMPT)
        .extract(&prompt)
        .await
        .map_err(|e| RubricGenError::Llm(e.to_string()))?;
    let mut message = prompt;
    if !audit.unstated_parameters.is_empty() {
        message.push_str(
            "\n\nThe assignment does NOT state the following, so students choose them \
             themselves (grade each student's own choice, and do not assume one):\n",
        );
        for line in &audit.unstated_parameters {
            let _ = writeln!(message, "- {line}");
        }
    }
    let draft: DraftRubric = client
        .with_system(RUBRIC_PROMPT)
        .extract(&message)
        .await
        .map_err(|e| RubricGenError::Llm(e.to_string()))?;
    let rubric = Rubric {
        criteria: draft
            .criterion
            .into_iter()
            .map(|c| Criterion {
                name: c.name.trim().to_owned(),
                desc: c.desc.trim().to_owned(),
                pts: c.pts,
                rating: RatingScale::Ternary,
                grading: Grading::Standard,
                custom_scale: None,
                levels: Vec::new(),
            })
            .collect(),
    };
    if let Some(bad) = rubric
        .criteria
        .iter()
        .find(|c| c.pts <= 0.0 || c.desc.is_empty())
    {
        return Err(RubricGenError::Invalid(format!(
            "criterion '{}' needs a description and positive points",
            bad.name
        )));
    }
    rubric
        .validate()
        .map_err(|e| RubricGenError::Invalid(e.to_string()))?;
    Ok(Draft {
        rubric,
        unstated: audit.unstated_parameters,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;
    use tata_core::provider::StructuredMode;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::path};

    use super::*;

    /// Answers the audit and the rubric call by their system prompt.
    struct Model(Arc<Mutex<Vec<String>>>);

    impl Respond for Model {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body = String::from_utf8_lossy(&request.body).into_owned();
            self.0.lock().unwrap().push(body.clone());
            let content = if body.contains("meticulous reader") {
                json!({"unstated_parameters": ["Start node: NOT STATED"]})
            } else {
                json!({"criterion": [
                    {"name": "Search order", "desc": "Lists the nodes in BFS order from the student's start node.", "pts": 60},
                    {"name": "Path cost", "desc": "States the cost of the path found.", "pts": 40}
                ]})
            };
            ResponseTemplate::new(200).set_body_json(json!({
                "id": "x", "object": "chat.completion", "created": 0, "model": "m",
                "choices": [{"index": 0, "finish_reason": "stop",
                             "message": {"role": "assistant", "content": content.to_string()}}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
            }))
        }
    }

    #[tokio::test]
    async fn audit_findings_reach_the_rubric_call() {
        let server = MockServer::start().await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        Mock::given(path("/v1/chat/completions"))
            .respond_with(Model(Arc::clone(&seen)))
            .mount(&server)
            .await;
        let provider = Provider {
            name: "local".into(),
            base_url: format!("{}/v1", server.uri()),
            model: "m".into(),
            mode: StructuredMode::JsonSchema,
            api_key: None,
            temperature: Some(0.0),
        };
        let draft = draft_rubric(
            &provider,
            None,
            "Run BFS on the graph and report the path cost.",
        )
        .await
        .unwrap();
        assert_eq!(draft.unstated, ["Start node: NOT STATED"]);
        assert_eq!(draft.rubric.criteria.len(), 2);
        assert_eq!(draft.rubric.criteria[0].rating, RatingScale::Ternary);
        assert_eq!(draft.rubric.max_points(), 100.0);
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[1].contains("Start node: NOT STATED"),
            "audit stated as fact"
        );
    }
}
