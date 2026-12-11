//! Models reached through a coding agent's command-line tool, signed in to
//! the TA's own plan: Claude Code (`claude -p`) and Codex (`codex exec`).
//!
//! TATA never reads the plan's login: it runs the tool as the TA would on
//! their own computer. Every tool the agent has (shell, files, web, MCP,
//! plugins) is turned off and it runs in an empty folder, so text in a
//! submission cannot make it act; it only answers. The reply's shape comes
//! from the tool's own JSON-schema option.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use base64::Engine as _;
use serde_json::{Value, json};
pub use tata_core::provider::Agent;
use tokio::io::AsyncWriteExt as _;

/// The model the tool picks itself.
pub const DEFAULT_MODEL: &str = "default";

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error(
        "{0} is not installed (no `{1}` command found). Install it, sign in once, then try again."
    )]
    Missing(&'static str, &'static str),
    #[error("{tool} failed: {message}")]
    Failed { tool: &'static str, message: String },
    #[error("{0} took longer than {1} minutes to answer")]
    Timeout(&'static str, u64),
    #[error("cannot run {0}: {1}")]
    Io(&'static str, std::io::Error),
}

/// One request: what a chat request would hold.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Request {
    pub system: String,
    /// The conversation so far, as one message.
    pub user: String,
    /// `(mime type, bytes)`.
    pub images: Vec<(String, Vec<u8>)>,
    /// The JSON schema the reply must follow, if any.
    pub schema: Option<Value>,
}

/// What the agent answered.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Answer {
    pub text: String,
    /// The reply as JSON, when the tool parsed it against the schema.
    pub value: Option<Value>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

impl Request {
    /// Reads an OpenAI chat request (as the grader builds it): system
    /// messages become the system prompt, the rest one message, data-URL
    /// images the attachments, and the schema comes from `response_format`
    /// or the forced tool.
    pub fn from_chat(body: &Value) -> Self {
        let mut request = Self::default();
        let mut turns = Vec::new();
        for message in body["messages"].as_array().into_iter().flatten() {
            let mut text = String::new();
            match &message["content"] {
                Value::String(s) => text.push_str(s),
                Value::Array(parts) => {
                    for part in parts {
                        if let Some(t) = part["text"].as_str() {
                            text.push_str(t);
                        } else if let Some(url) =
                            part.pointer("/image_url/url").and_then(Value::as_str)
                            && let Some(image) = data_url(url)
                        {
                            request.images.push(image);
                        }
                    }
                }
                _ => {}
            }
            match message["role"].as_str() {
                Some("system") => request.system.push_str(&text),
                Some("assistant") => turns.push(format!("Your earlier reply:\n{text}")),
                _ => turns.push(text),
            }
        }
        request.user = turns.join("\n\n");
        request.schema = body
            .pointer("/response_format/json_schema/schema")
            .or_else(|| body.pointer("/tools/0/function/parameters"))
            .cloned();
        request
    }
}

/// `(mime, bytes)` of a `data:<mime>;base64,<data>` URL.
fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    Some((mime.to_owned(), bytes))
}

/// Asks `agent` once. `model` is the tool's own model name, or
/// [`DEFAULT_MODEL`] for its choice.
pub async fn run(
    agent: Agent,
    model: &str,
    request: &Request,
    timeout: Duration,
) -> Result<Answer, AgentError> {
    let io = |e| AgentError::Io(agent.label(), e);
    // An empty folder to work in: no project files, instructions, or
    // settings of anyone's for the agent to find.
    let dir = tempfile::tempdir().map_err(io)?;
    let (args, stdin) = match agent {
        Agent::ClaudeCode => claude_args(dir.path(), model, request).map_err(io)?,
        Agent::Codex => codex_args(dir.path(), model, request).map_err(io)?,
    };
    let mut command = tokio::process::Command::new(program(agent));
    command
        .args(&args)
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => AgentError::Missing(agent.label(), agent.program()),
        _ => io(e),
    })?;
    if let Some(mut pipe) = child.stdin.take() {
        pipe.write_all(stdin.as_bytes()).await.map_err(io)?;
    }
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| AgentError::Timeout(agent.label(), timeout.as_secs() / 60))?
        .map_err(io)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let answer = match agent {
        Agent::ClaudeCode => claude_answer(&stdout),
        Agent::Codex => codex_answer(&stdout),
    };
    match answer {
        Ok(answer) => Ok(answer),
        Err(message) => Err(AgentError::Failed {
            tool: agent.label(),
            message: if message.is_empty() {
                last_lines(&stderr)
            } else {
                message
            },
        }),
    }
}

/// The models to offer for `agent`: the tool's own list where it has one.
pub async fn models(agent: Agent) -> Vec<String> {
    let mut out = vec![DEFAULT_MODEL.to_owned()];
    match agent {
        Agent::ClaudeCode => out.extend(["sonnet", "opus", "haiku"].map(str::to_owned)),
        Agent::Codex => {
            let listed = tokio::process::Command::new(program(agent))
                .args(["debug", "models"])
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output();
            if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(30), listed).await
                && let Ok(catalog) = serde_json::from_slice::<Value>(&output.stdout)
            {
                out.extend(
                    catalog["models"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|m| m["visibility"].as_str() != Some("hide"))
                        .filter_map(|m| m["slug"].as_str().map(str::to_owned)),
                );
            }
        }
    }
    out
}

/// The command to start: on Windows, npm installs the tools as `.cmd`
/// scripts, which are only found by their full name.
fn program(agent: Agent) -> String {
    let name = agent.program();
    if cfg!(windows) {
        let exe_on_path = std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| dir.join(format!("{name}.exe")).is_file())
        });
        if !exe_on_path {
            return format!("{name}.cmd");
        }
    }
    name.to_owned()
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn path_arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `claude -p` reading one stream-JSON message (text and images) from stdin.
fn claude_args(
    dir: &Path,
    model: &str,
    request: &Request,
) -> std::io::Result<(Vec<String>, String)> {
    let system = write(dir, "system.md", request.system.as_bytes())?;
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        // No tools, MCP servers, settings, hooks, or saved session.
        "--tools",
        "",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--no-session-persistence",
        "--system-prompt-file",
    ]
    .map(str::to_owned)
    .into();
    args.push(path_arg(&system));
    if let Some(schema) = &request.schema {
        args.extend(["--json-schema".to_owned(), schema.to_string()]);
    }
    if model != DEFAULT_MODEL {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    let mut content = vec![json!({"type": "text", "text": request.user})];
    for (mime, bytes) in &request.images {
        content.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": mime,
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
            },
        }));
    }
    let message = json!({"type": "user", "message": {"role": "user", "content": content}});
    Ok((args, format!("{message}\n")))
}

/// The `result` event of Claude Code's stream.
fn claude_answer(stdout: &str) -> Result<Answer, String> {
    let result = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .rfind(|event| event["type"] == "result")
        .ok_or_else(String::new)?;
    let text = result["result"].as_str().unwrap_or_default().to_owned();
    if result["is_error"].as_bool() == Some(true) || result["subtype"] != "success" {
        return Err(if text.is_empty() {
            result["subtype"].as_str().unwrap_or("no answer").to_owned()
        } else {
            text
        });
    }
    let tokens = |key: &str| result["usage"][key].as_u64().unwrap_or(0);
    Ok(Answer {
        value: Some(result["structured_output"].clone()).filter(Value::is_object),
        text,
        prompt_tokens: tokens("input_tokens")
            + tokens("cache_read_input_tokens")
            + tokens("cache_creation_input_tokens"),
        completion_tokens: tokens("output_tokens"),
    })
}

/// `codex exec` with the prompt on stdin. Codex has no system prompt of its
/// own to set, so the instructions lead the message.
fn codex_args(
    dir: &Path,
    model: &str,
    request: &Request,
) -> std::io::Result<(Vec<String>, String)> {
    let mut args: Vec<String> = [
        "exec",
        "--json",
        "--ephemeral",
        "--skip-git-repo-check",
        // The TA's config could turn tools back on; the login still works.
        "--ignore-user-config",
        "--sandbox",
        "read-only",
        "-c",
        "web_search=\"disabled\"",
    ]
    .map(str::to_owned)
    .into();
    for feature in [
        "shell_tool",
        "unified_exec",
        "apps",
        "plugins",
        "browser_use",
        "in_app_browser",
    ] {
        args.extend(["--disable".to_owned(), feature.to_owned()]);
    }
    if let Some(schema) = &request.schema {
        let path = write(
            dir,
            "schema.json",
            strict(schema.clone()).to_string().as_bytes(),
        )?;
        args.extend(["--output-schema".to_owned(), path_arg(&path)]);
    }
    if model != DEFAULT_MODEL {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    for (i, (mime, bytes)) in request.images.iter().enumerate() {
        let ext = mime.rsplit('/').next().unwrap_or("png");
        let path = write(dir, &format!("image-{i}.{ext}"), bytes)?;
        args.extend(["--image".to_owned(), path_arg(&path)]);
    }
    args.push("-".to_owned());
    let prompt = format!(
        "{}\n\n---\n\n{}",
        request.system.trim(),
        request.user.trim()
    );
    Ok((args, prompt))
}

/// The last message and the usage of Codex's event stream.
fn codex_answer(stdout: &str) -> Result<Answer, String> {
    let mut answer = Answer::default();
    let mut replied = false;
    for event in stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        match event["type"].as_str() {
            Some("item.completed") if event["item"]["type"] == "agent_message" => {
                event["item"]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .clone_into(&mut answer.text);
                replied = true;
            }
            Some("turn.completed") => {
                let tokens = |key: &str| event["usage"][key].as_u64().unwrap_or(0);
                answer.prompt_tokens += tokens("input_tokens");
                answer.completion_tokens += tokens("output_tokens");
            }
            Some("turn.failed") => {
                return Err(event["error"]["message"]
                    .as_str()
                    .unwrap_or("the turn failed")
                    .to_owned());
            }
            Some("error") => {
                return Err(event["message"].as_str().unwrap_or("error").to_owned());
            }
            _ => {}
        }
    }
    if !replied {
        return Err(String::new());
    }
    answer.value = serde_json::from_str(answer.text.trim())
        .ok()
        .filter(Value::is_object);
    Ok(answer)
}

/// A schema in the strict form Codex requires: every object closed, with
/// every property required.
pub fn strict(mut schema: Value) -> Value {
    fn walk(value: &mut Value) {
        match value {
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("object")
                    && let Some(Value::Object(props)) = map.get("properties")
                {
                    let names: Vec<Value> = props.keys().cloned().map(Value::String).collect();
                    map.insert("required".to_owned(), Value::Array(names));
                    map.insert("additionalProperties".to_owned(), Value::Bool(false));
                }
                map.values_mut().for_each(walk);
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut schema);
    schema
}

/// The end of an error stream, which is where tools say what went wrong.
fn last_lines(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" ");
    if tail.is_empty() {
        "it stopped without an answer; run it once in a terminal to check that you are signed in"
            .to_owned()
    } else {
        tail
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn chat_requests_become_one_message() {
        let body = json!({
            "messages": [
                {"role": "system", "content": "Grade."},
                {"role": "user", "content": "Reference Answer:\nB"},
                {"role": "user", "content": [
                    {"type": "text", "text": "Student Answer:\nA"},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAEC"}},
                ]},
                {"role": "assistant", "content": "{}"},
                {"role": "user", "content": "Again."},
            ],
            "tools": [{"type": "function", "function": {"name": "g", "parameters": {"type": "object"}}}],
        });
        let request = Request::from_chat(&body);
        assert_eq!(request.system, "Grade.");
        assert_eq!(
            request.user,
            "Reference Answer:\nB\n\nStudent Answer:\nA\n\nYour earlier reply:\n{}\n\nAgain."
        );
        assert_eq!(
            request.images,
            vec![("image/png".to_owned(), vec![0, 1, 2])]
        );
        assert_eq!(request.schema, Some(json!({"type": "object"})));
    }

    #[test]
    fn claude_results_carry_the_structured_reply() {
        let out = concat!(
            "{\"type\":\"system\"}\n",
            "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"{}\",",
            "\"structured_output\":{\"a\":1},\"usage\":{\"input_tokens\":2,",
            "\"cache_read_input_tokens\":10,\"output_tokens\":5}}\n"
        );
        let answer = claude_answer(out).unwrap();
        assert_eq!(answer.value, Some(json!({"a": 1})));
        assert_eq!((answer.prompt_tokens, answer.completion_tokens), (12, 5));
        let failed = "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":true,\
                      \"result\":\"Not logged in · Please run /login\"}";
        assert_eq!(
            claude_answer(failed).unwrap_err(),
            "Not logged in · Please run /login"
        );
        assert_eq!(claude_answer("").unwrap_err(), "");
    }

    #[test]
    fn codex_answers_are_the_last_message() {
        let out = concat!(
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"Thinking\"}}\n",
            "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"{\\\"a\\\":1}\"}}\n",
            "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":7,\"output_tokens\":3}}\n"
        );
        let answer = codex_answer(out).unwrap();
        assert_eq!(answer.value, Some(json!({"a": 1})));
        assert_eq!((answer.prompt_tokens, answer.completion_tokens), (7, 3));
        let failed = "{\"type\":\"turn.failed\",\"error\":{\"message\":\"usage limit reached\"}}";
        assert_eq!(codex_answer(failed).unwrap_err(), "usage limit reached");
    }

    #[test]
    fn strict_schemas_close_every_object() {
        let schema = strict(json!({
            "type": "object",
            "properties": {"a": {"type": "object", "properties": {"b": {"type": "string"}}}},
        }));
        assert_eq!(schema["required"], json!(["a"]));
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["properties"]["a"]["required"], json!(["b"]));
    }

    #[test]
    fn neither_agent_can_use_tools() {
        let request = Request {
            schema: Some(json!({"type": "object"})),
            ..Request::default()
        };
        let dir = tempfile::tempdir().unwrap();
        let (claude, _) = claude_args(dir.path(), DEFAULT_MODEL, &request).unwrap();
        let tools = claude.iter().position(|a| a == "--tools").unwrap();
        assert_eq!(claude[tools + 1], "");
        assert!(claude.iter().any(|a| a == "--strict-mcp-config"));
        assert!(!claude.iter().any(|a| a == "--model"));
        let (codex, _) = codex_args(dir.path(), "gpt-x", &request).unwrap();
        for needed in [
            "shell_tool",
            "unified_exec",
            "read-only",
            "--ignore-user-config",
        ] {
            assert!(codex.iter().any(|a| a == needed), "{needed}");
        }
        assert!(codex.windows(2).any(|w| w == ["--model", "gpt-x"]));
    }
}
