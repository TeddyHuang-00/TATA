//! Talking to a provider before grading with it: which models it offers,
//! and whether a model answers at all.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tata_core::provider::Provider;

const TIMEOUT: Duration = Duration::from_secs(60);
const AGENT_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Eq, thiserror::Error, PartialEq)]
pub enum ProbeError {
    #[error("cannot reach {0}; check the address and that the server is running")]
    Unreachable(String),
    #[error("the provider rejected the API key (HTTP {0})")]
    Unauthorized(u16),
    #[error("the provider does not know model '{0}'")]
    UnknownModel(String),
    #[error("no answer within {0} seconds")]
    Timeout(u64),
    #[error("the provider answered HTTP {status}: {message}")]
    Http { status: u16, message: String },
    #[error("the provider's answer could not be read: {0}")]
    Unreadable(String),
    #[error("{0}")]
    Agent(String),
}

/// A model that answered.
#[derive(Clone, Debug, Deserialize, Eq, schemars::JsonSchema, PartialEq, Serialize)]
pub struct TestReport {
    /// How long the answer took, in milliseconds.
    pub millis: u64,
    /// The model the provider says answered.
    pub model: String,
}

fn client() -> Result<reqwest::Client, ProbeError> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(TIMEOUT)
        .build()
        .map_err(|e| ProbeError::Unreadable(e.to_string()))
}

fn url(base: &str, path: &str) -> String {
    format!("{}/{path}", base.trim_end_matches('/'))
}

fn authorize(request: reqwest::RequestBuilder, key: Option<&str>) -> reqwest::RequestBuilder {
    match key.filter(|k| !k.trim().is_empty()) {
        Some(key) => request.bearer_auth(key.trim()),
        None => request,
    }
}

fn send_error(base: &str, e: &reqwest::Error) -> ProbeError {
    if e.is_timeout() {
        ProbeError::Timeout(TIMEOUT.as_secs())
    } else {
        ProbeError::Unreachable(base.to_owned())
    }
}

async fn check(
    response: reqwest::Response,
    model: Option<&str>,
) -> Result<reqwest::Response, ProbeError> {
    let status = response.status().as_u16();
    if response.status().is_success() {
        return Ok(response);
    }
    let body = response.text().await.unwrap_or_default();
    let message = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("error"))
                .and_then(|m| m.as_str().map(str::to_owned))
        })
        .unwrap_or_else(|| body.chars().take(200).collect());
    Err(match status {
        401 | 403 => ProbeError::Unauthorized(status),
        404 if model.is_some() && message.to_lowercase().contains("model") => {
            ProbeError::UnknownModel(model.unwrap_or_default().to_owned())
        }
        _ => ProbeError::Http { status, message },
    })
}

/// The models the provider offers (`GET /models`), sorted.
pub async fn list_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>, ProbeError> {
    if let Some(agent) = crate::agent::Agent::from_url(base_url) {
        return Ok(crate::agent::models(agent).await);
    }
    let response = authorize(client()?.get(url(base_url, "models")), api_key)
        .send()
        .await
        .map_err(|e| send_error(base_url, &e))?;
    let body: serde_json::Value = check(response, None)
        .await?
        .json()
        .await
        .map_err(|e| ProbeError::Unreadable(e.to_string()))?;
    let entries = body
        .get("data")
        .or_else(|| body.get("models"))
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ProbeError::Unreadable("no model list".to_owned()))?;
    let mut models: Vec<String> = entries
        .iter()
        .filter_map(|m| {
            m.get("id")
                .or_else(|| m.get("name"))
                .and_then(|v| v.as_str())
        })
        .map(str::to_owned)
        .collect();
    models.sort();
    models.dedup();
    Ok(models)
}

/// Asks the model for a one-word reply.
pub async fn test(provider: &Provider, api_key: Option<&str>) -> Result<TestReport, ProbeError> {
    let started = Instant::now();
    if let Some(agent) = provider.agent() {
        let request = crate::agent::Request {
            user: "Reply with the single word OK.".to_owned(),
            ..crate::agent::Request::default()
        };
        // Agents start slower than an API: they load their own instructions.
        crate::agent::run(agent, &provider.model, &request, AGENT_TIMEOUT)
            .await
            .map_err(|e| ProbeError::Agent(e.to_string()))?;
        return Ok(TestReport {
            millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            model: provider.model.clone(),
        });
    }
    let request = client()?
        .post(url(&provider.base_url, "chat/completions"))
        .json(&json!({
            "model": provider.model,
            "messages": [{"role": "user", "content": "Reply with the single word OK."}],
            "max_tokens": 16,
            "temperature": 0,
        }));
    let response = authorize(request, api_key)
        .send()
        .await
        .map_err(|e| send_error(&provider.base_url, &e))?;
    let body: serde_json::Value = check(response, Some(&provider.model))
        .await?
        .json()
        .await
        .map_err(|e| ProbeError::Unreadable(e.to_string()))?;
    if body.pointer("/choices/0").is_none() {
        return Err(ProbeError::Unreadable("no reply in the answer".to_owned()));
    }
    Ok(TestReport {
        millis: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        model: body
            .get("model")
            .and_then(|m| m.as_str())
            .unwrap_or(&provider.model)
            .to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use tata_core::provider::StructuredMode;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    use super::*;

    fn provider(server: &MockServer, model: &str) -> Provider {
        Provider {
            name: "x".into(),
            base_url: format!("{}/v1", server.uri()),
            model: model.into(),
            mode: StructuredMode::Json,
            api_key: None,
            temperature: None,
        }
    }

    #[tokio::test]
    async fn lists_models_with_the_key() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("authorization", "Bearer k"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"id": "b-model"}, {"id": "a-model"}]
            })))
            .mount(&server)
            .await;
        let models = list_models(&format!("{}/v1", server.uri()), Some("k"))
            .await
            .unwrap();
        assert_eq!(models, ["a-model", "b-model"]);
    }

    #[tokio::test]
    async fn explains_failures() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(401).set_body_json(json!({"error": {"message": "bad key"}})),
            )
            .mount(&server)
            .await;
        assert_eq!(
            test(&provider(&server, "m"), Some("k")).await,
            Err(ProbeError::Unauthorized(401))
        );
        assert!(matches!(
            list_models("http://127.0.0.1:9", None).await,
            Err(ProbeError::Unreachable(_))
        ));
    }

    #[tokio::test]
    async fn a_reply_passes() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "model": "m-2026", "choices": [{"message": {"role": "assistant", "content": "OK"}}]
            })))
            .mount(&server)
            .await;
        let report = test(&provider(&server, "m"), None).await.unwrap();
        assert_eq!(report.model, "m-2026");
    }
}
