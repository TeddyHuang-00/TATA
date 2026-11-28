//! Finding a local model server, so first-run setup needs no typing.

use std::time::Duration;

/// Ollama's default address.
pub const OLLAMA: &str = "http://localhost:11434";

/// Models installed in a running Ollama, or `None` if it is not running.
pub async fn ollama_models(base: &str) -> Option<Vec<String>> {
    #[derive(serde::Deserialize)]
    struct Tags {
        models: Vec<Model>,
    }
    #[derive(serde::Deserialize)]
    struct Model {
        name: String,
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let tags: Tags = client
        .get(format!("{}/api/tags", base.trim_end_matches('/')))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    Some(tags.models.into_iter().map(|m| m.name).collect())
}

#[cfg(test)]
mod tests {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    use super::*;

    #[tokio::test]
    async fn lists_models_or_reports_absence() {
        let server = MockServer::start().await;
        Mock::given(path("/api/tags"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"models": [{"name": "qwen3.8:latest"}]})),
            )
            .mount(&server)
            .await;
        assert_eq!(
            ollama_models(&server.uri()).await,
            Some(vec!["qwen3.8:latest".to_owned()])
        );
        assert_eq!(ollama_models("http://127.0.0.1:9").await, None);
    }
}
