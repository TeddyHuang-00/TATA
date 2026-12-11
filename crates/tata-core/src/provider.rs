//! LLM providers: where to send grading requests and how to get structured
//! output back.
//!
//! One provider per `library/providers/<name>.toml`:
//!
//! ```toml
//! base_url = "http://localhost:11434/v1"
//! model = "qwen3.8:latest"
//! mode = "json_schema"
//! api_key = "${DEEPSEEK_API_KEY}"   # optional; ${VAR} reads the environment
//! temperature = 0.0                 # optional
//! ```
//!
//! `base_url = "cli:claude"` or `"cli:codex"` grades with a coding agent's
//! command-line tool instead, signed in to the TA's own plan (see [`Agent`]).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// How structured output is requested from the model.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuredMode {
    /// The schema is a tool the model is forced to call. Works with most
    /// OpenAI-compatible servers.
    #[default]
    #[serde(alias = "tools_strict", alias = "tools")]
    ToolCall,
    /// `response_format: json_schema` (strict). Best when the server supports
    /// it.
    JsonSchema,
    /// `response_format: json_object` with the schema spelled out in the
    /// prompt.
    #[serde(alias = "json_mode", alias = "markdown_json_mode")]
    Json,
}

impl StructuredMode {
    pub const ALL: [Self; 3] = [Self::ToolCall, Self::JsonSchema, Self::Json];

    pub const fn label(self) -> &'static str {
        match self {
            Self::ToolCall => "Tool call",
            Self::JsonSchema => "JSON schema",
            Self::Json => "JSON",
        }
    }
}

/// A coding agent whose command-line tool TATA runs, signed in to the TA's
/// own plan (a Claude or a `ChatGPT` subscription), in place of an API.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Agent {
    /// Claude Code (`claude -p`).
    ClaudeCode,
    /// OpenAI Codex (`codex exec`).
    Codex,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::ClaudeCode, Self::Codex];

    /// The address a provider file gives for it.
    pub const fn url(self) -> &'static str {
        match self {
            Self::ClaudeCode => "cli:claude",
            Self::Codex => "cli:codex",
        }
    }

    /// The agent an address names, if it names one.
    pub fn from_url(url: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|a| a.url().eq_ignore_ascii_case(url.trim()))
    }

    /// The program to run.
    pub const fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

/// A configured LLM endpoint.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    /// Display name; the file stem when loaded from disk.
    #[serde(skip)]
    pub name: String,
    /// OpenAI-compatible base URL, e.g. `https://api.deepseek.com`.
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub mode: StructuredMode,
    /// Literal key, a `${VAR}` placeholder, or absent for keyless local
    /// servers. The desktop app stores keys in the OS keyring instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
}

impl Provider {
    /// Loads `<dir>/<name>.toml`.
    pub fn load(path: &Path) -> Result<Self, ProviderError> {
        let text = std::fs::read_to_string(path).map_err(|source| ProviderError::Io {
            path: path.to_owned(),
            source,
        })?;
        let mut provider: Self = toml::from_str(&text).map_err(|e| ProviderError::Parse {
            path: path.to_owned(),
            message: e.message().to_owned(),
        })?;
        provider.name = path
            .file_stem()
            .map_or_else(String::new, |s| s.to_string_lossy().into_owned());
        let problems = provider.problems();
        if problems.is_empty() {
            Ok(provider)
        } else {
            Err(ProviderError::Invalid {
                path: path.to_owned(),
                problems,
            })
        }
    }

    /// The provider file's text (without the name, which is the file name).
    #[expect(clippy::expect_used, reason = "every field maps onto a TOML value")]
    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("a provider serializes to TOML")
    }

    /// Field-level problems, for inline display.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !(self.base_url.starts_with("http://")
            || self.base_url.starts_with("https://")
            || self.agent().is_some())
        {
            out.push(
                "base_url must start with http:// or https:// (or be cli:claude or cli:codex)"
                    .to_owned(),
            );
        }
        if self.model.trim().is_empty() {
            out.push("model cannot be empty".to_owned());
        }
        if let Some(t) = self.temperature
            && !(0.0..=2.0).contains(&t)
        {
            out.push(format!("temperature must be between 0 and 2 (got {t})"));
        }
        out
    }

    /// The API key with `${VAR}` placeholders resolved from `env`.
    /// Unset variables resolve to an empty string.
    pub fn resolved_api_key(&self, env: impl Fn(&str) -> Option<String>) -> Option<String> {
        self.api_key
            .as_deref()
            .map(|key| resolve_placeholders(key, env))
    }

    /// The coding agent this runs through, when it is one.
    pub fn agent(&self) -> Option<Agent> {
        Agent::from_url(&self.base_url)
    }

    /// Whether this needs no API key: a server on this computer (Ollama, LM
    /// Studio, llama.cpp), or a coding agent signed in to a plan.
    pub fn is_local(&self) -> bool {
        if self.agent().is_some() {
            return true;
        }
        let host = self
            .base_url
            .split("://")
            .nth(1)
            .unwrap_or_default()
            .split(['/', ':'])
            .next()
            .unwrap_or_default();
        matches!(
            host,
            "localhost" | "127.0.0.1" | "::1" | "[::1]" | "0.0.0.0"
        )
    }
}

/// Replaces every `${NAME}` in `value` with `env(NAME)` (empty when unset).
pub fn resolve_placeholders(value: &str, env: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let Some(len) = rest[start + 2..].find('}') else {
            break;
        };
        let name = &rest[start + 2..start + 2 + len];
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            out.push_str(&rest[..start + 2]);
            rest = &rest[start + 2..];
            continue;
        }
        out.push_str(&rest[..start]);
        out.push_str(&env(name).unwrap_or_default());
        rest = &rest[start + 3 + len..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("cannot read provider {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("provider {path} is not valid: {message}")]
    Parse {
        path: std::path::PathBuf,
        message: String,
    },
    #[error("provider {path} has problems: {}", problems.join("; "))]
    Invalid {
        path: std::path::PathBuf,
        problems: Vec<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        (name == "KEY").then(|| "secret".to_owned())
    }

    #[test]
    fn placeholders_resolve_and_unknown_become_empty() {
        assert_eq!(resolve_placeholders("${KEY}", env), "secret");
        assert_eq!(
            resolve_placeholders("a-${KEY}-${NOPE}-b", env),
            "a-secret--b"
        );
        assert_eq!(resolve_placeholders("${not valid}", env), "${not valid}");
        assert_eq!(resolve_placeholders("${KEY", env), "${KEY");
        assert_eq!(resolve_placeholders("plain", env), "plain");
    }

    #[test]
    fn v1_providers_load_with_legacy_mode_names() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/v1");
        let ollama = Provider::load(&dir.join("ollama.toml")).unwrap();
        assert_eq!(ollama.name, "ollama");
        assert_eq!(ollama.mode, StructuredMode::Json, "json_mode alias");
        assert!(ollama.is_local());
        let deepseek = Provider::load(&dir.join("deepseek.toml")).unwrap();
        assert_eq!(deepseek.mode, StructuredMode::ToolCall);
        assert!(!deepseek.is_local());
        assert_eq!(
            deepseek.resolved_api_key(|_| Some("k".into())).as_deref(),
            Some("k")
        );
    }

    #[test]
    fn problems_are_reported() {
        let p = Provider {
            name: "x".into(),
            base_url: "localhost".into(),
            model: " ".into(),
            mode: StructuredMode::Json,
            api_key: None,
            temperature: Some(3.0),
        };
        assert_eq!(p.problems().len(), 3);
    }
}
