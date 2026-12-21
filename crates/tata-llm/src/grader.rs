//! Sending one submission to the model and getting a validated grade back.

use std::time::Duration;

use base64::Engine as _;
use serde_json::{Value, json};
use tata_core::{
    provider::{Provider, StructuredMode},
    rubric::Rubric,
    score::GradeResponse,
};

use crate::schema::{self, TOOL_NAME};

/// Re-asks after a reply that does not match the schema.
const MAX_REASKS: usize = 2;
/// Retries after rate limits, server errors, and network failures.
const MAX_HTTP_RETRIES: u32 = 4;
/// Longest a single model reply may take.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
/// Images sent per request at most; extra ones are dropped (pages first kept).
pub const MAX_IMAGES: usize = 24;

/// What the model sees for one submission.
#[derive(Clone, Debug, Default)]
pub struct GradeInput {
    pub system_prompt: String,
    /// Reference solution, if the assignment has one.
    pub reference: Option<String>,
    /// The student's submission as Markdown.
    pub student: String,
    /// Figures and page images, for vision models.
    pub images: Vec<ImageInput>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageInput {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Tokens used, for cost display.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Self) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
    }
}

/// A validated grade.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GradeOutput {
    pub response: GradeResponse,
    pub usage: Usage,
    /// Images dropped to fit the model's context, if any.
    pub images_dropped: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum GradeError {
    #[error("cannot reach {url}: {source}")]
    Network {
        url: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("the provider rejected the API key (HTTP {0}) — check it in the provider settings")]
    Unauthorized(u16),
    #[error("the provider does not know model '{0}' — check the model name")]
    UnknownModel(String),
    #[error(
        "the model took longer than {0} minutes to answer; for a local model, lower max_parallel (it queues requests)"
    )]
    Timeout(u64),
    #[error("the provider answered HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("the model's reply did not follow the rubric format after {tries} tries: {problems}")]
    InvalidReply { tries: usize, problems: String },
    #[error("the submission is too long for this model's context window")]
    TooLong,
    #[error("cannot set up grading: {0}")]
    Setup(String),
    #[error("{0}")]
    Agent(String),
}

/// Grades submissions against one rubric with one provider.
#[derive(Clone)]
pub struct Grader {
    http: reqwest::Client,
    provider: Provider,
    api_key: Option<String>,
    schema: Value,
    /// For filling in the ratings of criteria that rate items one by one.
    rubric: Rubric,
    tool: struct_llm::ToolDefinition,
    validator: std::sync::Arc<jsonschema::Validator>,
    backoff: Duration,
}

impl std::fmt::Debug for Grader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Grader")
            .field("provider", &self.provider.name)
            .field("model", &self.provider.model)
            .finish_non_exhaustive()
    }
}

impl Grader {
    /// `api_key` is the resolved key (from the keyring or environment);
    /// `None` or empty for keyless local servers.
    pub fn new(
        provider: Provider,
        api_key: Option<String>,
        rubric: &Rubric,
    ) -> Result<Self, GradeError> {
        let setup = |e: &dyn std::fmt::Display| GradeError::Setup(e.to_string());
        let schema = schema::grading_schema(rubric).map_err(|e| setup(&e))?;
        let validator = jsonschema::validator_for(&schema).map_err(|e| setup(&e))?;
        Ok(Self {
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .timeout(REQUEST_TIMEOUT)
                .build()
                .map_err(|e| setup(&e))?,
            api_key: api_key.filter(|k| !k.trim().is_empty()),
            tool: schema::grading_tool(rubric).map_err(|e| setup(&e))?,
            schema,
            rubric: rubric.clone(),
            validator: std::sync::Arc::new(validator),
            provider,
            backoff: Duration::from_secs(1),
        })
    }

    #[cfg(test)]
    pub(crate) const fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    pub const fn provider(&self) -> &Provider {
        &self.provider
    }

    /// Grades one submission.
    pub async fn grade(&self, input: &GradeInput) -> Result<GradeOutput, GradeError> {
        let mut images: Vec<&ImageInput> = input
            .images
            .iter()
            .filter(|i| is_supported_image(&i.mime))
            .take(MAX_IMAGES)
            .collect();
        let mut dropped = input.images.len() - images.len();
        let mut usage = Usage::default();
        let mut transcript = self.messages(input, &images);
        let mut problems = String::new();

        let mut attempt = 0;
        while attempt <= MAX_REASKS {
            let reply = self.complete(&transcript).await;
            let reply = match reply {
                Err(GradeError::TooLong) if !images.is_empty() => {
                    // Shed half the images and try again; the text is what
                    // matters most.
                    let keep = images.len() / 2;
                    dropped += images.len() - keep;
                    images.truncate(keep);
                    transcript = self.messages(input, &images);
                    tracing::warn!(keep, "context overflow; retrying with fewer images");
                    continue;
                }
                other => other?,
            };
            usage += reply.usage;
            let raw = reply.raw.clone();
            match self.check(reply.value) {
                Ok(response) => {
                    return Ok(GradeOutput {
                        response,
                        usage,
                        images_dropped: dropped,
                    });
                }
                Err(found) => {
                    problems = found;
                    tracing::warn!(attempt, problems, "grading reply invalid; re-asking");
                    transcript.push(json!({"role": "assistant", "content": raw}));
                    transcript.push(json!({
                        "role": "user",
                        "content": format!(
                            "Your reply did not match the required format: {problems}\n\
                             Reply again with the complete corrected result for every criterion."
                        ),
                    }));
                }
            }
            attempt += 1;
        }
        Err(GradeError::InvalidReply {
            tries: MAX_REASKS + 1,
            problems,
        })
    }

    fn messages(&self, input: &GradeInput, images: &[&ImageInput]) -> Vec<Value> {
        let mut system = input.system_prompt.trim().to_owned();
        if self.provider.mode == StructuredMode::Json {
            system.push_str(
                "\n\n## Reply format\nReply with a single JSON object (no prose, no code fence) \
                 matching this JSON schema:\n",
            );
            system.push_str(&self.schema.to_string());
        }
        let mut messages = vec![json!({"role": "system", "content": system})];
        if let Some(reference) = input.reference.as_deref().filter(|r| !r.trim().is_empty()) {
            messages.push(
                json!({"role": "user", "content": format!("Reference Answer:\n{reference}")}),
            );
        }
        let text = format!("Student Answer:\n{}", input.student);
        if images.is_empty() {
            messages.push(json!({"role": "user", "content": text}));
        } else {
            let mut parts = vec![json!({"type": "text", "text": text})];
            for image in images {
                let data = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
                parts.push(json!({
                    "type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{data}", image.mime)},
                }));
            }
            messages.push(json!({"role": "user", "content": parts}));
        }
        messages
    }

    fn request_body(&self, messages: &[Value]) -> Value {
        let mut body = match self.provider.mode {
            StructuredMode::ToolCall => {
                // struct-llm builds the forced-tool request; our messages
                // replace its text-only ones so images survive.
                let mut body = struct_llm::build_enforced_tool_request(
                    &[],
                    &self.tool,
                    struct_llm::Provider::OpenAI,
                );
                body["messages"] = Value::Array(messages.to_vec());
                body
            }
            StructuredMode::JsonSchema => json!({
                "messages": messages,
                "response_format": {
                    "type": "json_schema",
                    "json_schema": {"name": "grading", "schema": self.schema, "strict": true},
                },
            }),
            StructuredMode::Json => json!({
                "messages": messages,
                "response_format": {"type": "json_object"},
            }),
        };
        body["model"] = json!(self.provider.model);
        if let Some(t) = self.provider.temperature {
            body["temperature"] = json!(t);
        }
        body
    }

    /// One chat completion, with retries for transient failures.
    async fn complete(&self, messages: &[Value]) -> Result<Reply, GradeError> {
        if let Some(agent) = self.provider.agent() {
            let request = crate::agent::Request::from_chat(&self.request_body(messages));
            let run = || crate::agent::run(agent, &self.provider.model, &request, REQUEST_TIMEOUT);
            // A failed turn (a plan's brief hiccup, a reply flagged by
            // mistake) often goes through the second time.
            let answer = match run().await {
                Err(crate::agent::AgentError::Failed { message, .. }) => {
                    tracing::warn!(message, "agent failed; trying once more");
                    tokio::time::sleep(self.backoff).await;
                    run().await
                }
                other => other,
            }
            .map_err(|e| GradeError::Agent(e.to_string()))?;
            let raw = answer
                .value
                .as_ref()
                .map_or_else(|| answer.text.clone(), Value::to_string);
            return Ok(Reply {
                value: answer.value.or_else(|| extract_json(&answer.text)),
                raw,
                usage: Usage {
                    prompt_tokens: answer.prompt_tokens,
                    completion_tokens: answer.completion_tokens,
                },
            });
        }
        let url = format!(
            "{}/chat/completions",
            self.provider.base_url.trim_end_matches('/')
        );
        let body = self.request_body(messages);
        let mut attempt = 0;
        let response = loop {
            let mut request = self.http.post(&url).json(&body);
            if let Some(key) = &self.api_key {
                request = request.bearer_auth(key);
            }
            let result = request.send().await;
            let retry_after = match &result {
                Ok(r) if r.status().as_u16() == 429 || r.status().is_server_error() => Some(
                    r.headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(Duration::from_secs),
                ),
                Err(e) if e.is_connect() && !e.is_timeout() => Some(None),
                _ => None,
            };
            match retry_after {
                Some(wait) if attempt < MAX_HTTP_RETRIES => {
                    attempt += 1;
                    let delay = wait.unwrap_or_else(|| self.backoff * 2u32.pow(attempt - 1));
                    tracing::warn!(attempt, ?delay, "provider busy; retrying");
                    tokio::time::sleep(delay).await;
                }
                _ => {
                    break result.map_err(|source| {
                        if source.is_timeout() {
                            GradeError::Timeout(REQUEST_TIMEOUT.as_secs() / 60)
                        } else {
                            GradeError::Network {
                                url: url.clone(),
                                source,
                            }
                        }
                    })?;
                }
            }
        };

        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|source| GradeError::Network {
                url: url.clone(),
                source,
            })?;
        if !(200..300).contains(&status) {
            return Err(http_error(status, &text, &self.provider.model));
        }
        self.parse_reply(&text)
    }

    fn parse_reply(&self, body: &str) -> Result<Reply, GradeError> {
        let parsed: Value = serde_json::from_str(body).map_err(|e| GradeError::Http {
            status: 200,
            message: format!("response is not JSON: {e}"),
        })?;
        let usage = Usage {
            prompt_tokens: parsed
                .pointer("/usage/prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            completion_tokens: parsed
                .pointer("/usage/completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        };
        let finish = parsed
            .pointer("/choices/0/finish_reason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let content = parsed
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        // Tool call first; some local models ignore tool_choice and answer in
        // text.
        let from_tool = (self.provider.mode == StructuredMode::ToolCall)
            .then(|| struct_llm::extract_tool_calls(body, struct_llm::Provider::OpenAI).ok())
            .flatten()
            .and_then(|calls| calls.into_iter().find(|c| c.name == TOOL_NAME))
            .map(|call| match call.arguments {
                // Some servers double-encode arguments.
                Value::String(s) => serde_json::from_str(&s).unwrap_or(Value::String(s)),
                other => other,
            });
        let (value, raw) = from_tool.map_or_else(
            || (extract_json(&content), content),
            |value| {
                let raw = value.to_string();
                (Some(value), raw)
            },
        );
        if finish == "length" && value.is_none() {
            return Err(GradeError::TooLong);
        }
        Ok(Reply { value, raw, usage })
    }

    /// Validates a reply; `Err` carries problems to send back to the model.
    fn check(&self, value: Option<Value>) -> Result<GradeResponse, String> {
        let mut value = value.ok_or_else(|| "the reply was not a JSON object".to_owned())?;
        schema::normalize_ratings(&mut value, &self.schema);
        let problems: Vec<String> = self
            .validator
            .iter_errors(&value)
            .take(8)
            .map(|e| {
                let at = e.instance_path().to_string();
                if at.is_empty() {
                    e.to_string()
                } else {
                    format!("at {at}: {e}")
                }
            })
            .collect();
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        schema::combine_items(&mut value, &self.rubric);
        serde_json::from_value(value).map_err(|e| e.to_string())
    }
}

struct Reply {
    value: Option<Value>,
    raw: String,
    usage: Usage,
}

fn is_supported_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

/// Parses a JSON object from model text, tolerating code fences and prose.
pub(crate) fn extract_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(value @ Value::Object(_)) = serde_json::from_str(trimmed) {
        return Some(value);
    }
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    (start < end)
        .then(|| serde_json::from_str(&trimmed[start..=end]).ok())
        .flatten()
        .filter(Value::is_object)
}

fn http_error(status: u16, body: &str, model: &str) -> GradeError {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    let lower = message.to_lowercase();
    match status {
        401 | 403 => GradeError::Unauthorized(status),
        404 if lower.contains("model") => GradeError::UnknownModel(model.to_owned()),
        400 if lower.contains("context")
            || lower.contains("too long")
            || lower.contains("maximum") =>
        {
            GradeError::TooLong
        }
        _ => GradeError::Http { status, message },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pretty_assertions::assert_eq;
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::path};

    use super::*;

    fn rubric() -> Rubric {
        "[[criterion]]\nname = 'A'\ndesc = 'd'\nrating = 'binary'\npts = 1\n"
            .parse()
            .unwrap()
    }

    fn provider(server: &MockServer, mode: StructuredMode) -> Provider {
        Provider {
            name: "test".into(),
            base_url: format!("{}/v1", server.uri()),
            model: "m".into(),
            mode,
            api_key: None,
            temperature: Some(0.0),
        }
    }

    const GOOD: &str = r#"{"a":{"chain_of_thought":"fine","rating":"Correct","feedback":null}}"#;

    fn content_reply(content: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"finish_reason": "stop", "message": {"content": content}}],
            "usage": {"prompt_tokens": 10, "completion_tokens": 5}
        }))
    }

    /// Replies with each template in turn and records request bodies.
    struct Sequence {
        replies: Mutex<Vec<ResponseTemplate>>,
        seen: Arc<Mutex<Vec<Value>>>,
    }

    impl Respond for Sequence {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            self.seen
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&request.body).unwrap());
            let mut replies = self.replies.lock().unwrap();
            if replies.len() > 1 {
                replies.remove(0)
            } else {
                replies[0].clone()
            }
        }
    }

    async fn serve(replies: Vec<ResponseTemplate>) -> (MockServer, Arc<Mutex<Vec<Value>>>) {
        let server = MockServer::start().await;
        let seen = Arc::new(Mutex::new(Vec::new()));
        Mock::given(path("/v1/chat/completions"))
            .respond_with(Sequence {
                replies: Mutex::new(replies),
                seen: Arc::clone(&seen),
            })
            .mount(&server)
            .await;
        (server, seen)
    }

    fn input() -> GradeInput {
        GradeInput {
            system_prompt: "Grade kindly.".into(),
            reference: Some("ref".into()),
            student: "answer".into(),
            images: vec![],
        }
    }

    #[tokio::test]
    async fn tool_call_mode_forces_the_tool_and_reads_arguments() {
        let reply = ResponseTemplate::new(200).set_body_json(json!({
            "choices": [{"finish_reason": "tool_calls", "message": {"tool_calls": [{
                "id": "1", "type": "function",
                "function": {"name": TOOL_NAME, "arguments": GOOD}
            }]}}]
        }));
        let (server, seen) = serve(vec![reply]).await;
        let grader =
            Grader::new(provider(&server, StructuredMode::ToolCall), None, &rubric()).unwrap();
        let out = grader.grade(&input()).await.unwrap();
        assert_eq!(out.response["a"].rating, "correct");
        let body = &seen.lock().unwrap()[0];
        assert_eq!(body["tool_choice"]["function"]["name"], TOOL_NAME);
        assert_eq!(body["model"], "m");
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["messages"][1]["content"], "Reference Answer:\nref");
        assert_eq!(body["messages"][2]["content"], "Student Answer:\nanswer");
    }

    #[tokio::test]
    async fn json_schema_mode_sends_strict_schema() {
        let (server, seen) = serve(vec![content_reply(GOOD)]).await;
        let grader = Grader::new(
            provider(&server, StructuredMode::JsonSchema),
            Some("k".into()),
            &rubric(),
        )
        .unwrap();
        let out = grader.grade(&input()).await.unwrap();
        assert_eq!(
            out.usage,
            Usage {
                prompt_tokens: 10,
                completion_tokens: 5
            }
        );
        let body = &seen.lock().unwrap()[0];
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
    }

    #[tokio::test]
    async fn json_mode_puts_schema_in_prompt_and_tolerates_fences() {
        let (server, seen) =
            serve(vec![content_reply(&format!("Sure!\n```json\n{GOOD}\n```"))]).await;
        let grader = Grader::new(provider(&server, StructuredMode::Json), None, &rubric()).unwrap();
        grader.grade(&input()).await.unwrap();
        let body = &seen.lock().unwrap()[0];
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("\"chain_of_thought\"")
        );
        assert_eq!(body["response_format"]["type"], "json_object");
    }

    #[tokio::test]
    async fn invalid_reply_is_reasked_with_the_problem() {
        let bad = r#"{"a":{"chain_of_thought":"x","rating":"partial","feedback":null}}"#;
        let (server, seen) = serve(vec![content_reply(bad), content_reply(GOOD)]).await;
        let grader = Grader::new(
            provider(&server, StructuredMode::JsonSchema),
            None,
            &rubric(),
        )
        .unwrap();
        let out = grader.grade(&input()).await.unwrap();
        assert_eq!(out.usage.prompt_tokens, 20);
        let second = &seen.lock().unwrap()[1];
        let messages = second["messages"].as_array().unwrap();
        assert_eq!(messages[messages.len() - 2]["role"], "assistant");
        assert!(
            messages.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("/a/rating")
        );
    }

    #[tokio::test]
    async fn gives_up_after_repeated_invalid_replies() {
        let (server, seen) = serve(vec![content_reply("I refuse.")]).await;
        let grader = Grader::new(provider(&server, StructuredMode::Json), None, &rubric()).unwrap();
        let err = grader.grade(&input()).await.unwrap_err();
        assert!(
            matches!(err, GradeError::InvalidReply { tries: 3, .. }),
            "{err}"
        );
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn rate_limits_are_retried_and_auth_errors_are_not() {
        let (server, seen) = serve(vec![ResponseTemplate::new(429), content_reply(GOOD)]).await;
        let grader = Grader::new(provider(&server, StructuredMode::Json), None, &rubric())
            .unwrap()
            .with_backoff(Duration::from_millis(1));
        grader.grade(&input()).await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 2);

        let (server, _) = serve(vec![ResponseTemplate::new(401)]).await;
        let grader = Grader::new(provider(&server, StructuredMode::Json), None, &rubric()).unwrap();
        assert!(matches!(
            grader.grade(&input()).await,
            Err(GradeError::Unauthorized(401))
        ));
    }

    #[tokio::test]
    async fn images_are_sent_and_shed_on_context_overflow() {
        let overflow = ResponseTemplate::new(400)
            .set_body_json(json!({"error": {"message": "maximum context length exceeded"}}));
        let (server, seen) = serve(vec![overflow, content_reply(GOOD)]).await;
        let grader = Grader::new(provider(&server, StructuredMode::Json), None, &rubric()).unwrap();
        let mut input = input();
        input.images = vec![
            ImageInput {
                mime: "image/png".into(),
                bytes: vec![1, 2, 3],
            },
            ImageInput {
                mime: "image/png".into(),
                bytes: vec![4],
            },
            ImageInput {
                mime: "image/emf".into(),
                bytes: vec![5],
            },
        ];
        let out = grader.grade(&input).await.unwrap();
        assert_eq!(out.images_dropped, 2, "emf unsupported + one shed");
        let seen = seen.lock().unwrap().clone();
        let first_parts = seen[0]["messages"][2]["content"].as_array().unwrap().len();
        let second_parts = seen[1]["messages"][2]["content"].as_array().unwrap().len();
        assert_eq!((first_parts, second_parts), (3, 2));
        assert!(
            seen[0]["messages"][2]["content"][1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,AQID")
        );
    }

    #[test]
    fn json_extraction() {
        assert!(extract_json("{\"a\":1}").is_some());
        assert!(extract_json("text {\"a\":1} more").is_some());
        assert!(extract_json("[1,2]").is_none());
        assert!(extract_json("no json").is_none());
    }
}
