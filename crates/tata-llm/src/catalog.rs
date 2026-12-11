//! Known model providers and their models, from the models.dev catalog.
//!
//! A trimmed snapshot (OpenAI-compatible providers only) ships inside TATA,
//! so presets work offline; [`refresh`] downloads the current catalog. Each
//! preset carries the base URL TATA's OpenAI-compatible client needs, which
//! models.dev omits for providers that have their own SDK, hence the small
//! [`OPENAI_COMPATIBLE`] table. Local servers are added on top.
//!
//! The catalog is read leniently, with only the fields TATA needs: an entry
//! that does not fit is skipped instead of failing the whole catalog (the
//! live catalog has had a model id with spaces in it, which strict parsers,
//! such as the models-dev-rs crate, reject outright).

use std::{collections::BTreeMap, io::Read, path::Path};

use serde::{Deserialize, Serialize};
use tata_core::provider::StructuredMode;

/// The bundled snapshot (`just presets` refreshes it).
const SNAPSHOT: &[u8] = include_bytes!("../assets/models-dev.json.gz");

/// Base URLs of the OpenAI-compatible endpoints of providers that models.dev
/// lists with their own SDK instead.
const OPENAI_COMPATIBLE: &[(&str, &str)] = &[
    ("openai", "https://api.openai.com/v1"),
    ("anthropic", "https://api.anthropic.com/v1"),
    (
        "google",
        "https://generativelanguage.googleapis.com/v1beta/openai",
    ),
    ("groq", "https://api.groq.com/openai/v1"),
    ("mistral", "https://api.mistral.ai/v1"),
    ("xai", "https://api.x.ai/v1"),
    ("cerebras", "https://api.cerebras.ai/v1"),
];

/// The OpenAI-compatible address of a provider models.dev lists by its
/// Anthropic-style one, where TATA knows it (`None`: leave it out).
fn openai_twin(api: &str) -> Option<String> {
    // MiniMax serves both, its token plans included.
    let host = api.split("://").nth(1)?.split('/').next()?;
    matches!(host, "api.minimax.io" | "api.minimax.cn").then(|| api.replace("/anthropic/v1", "/v1"))
}

/// Servers that run on this computer, and coding agents signed in to the
/// TA's plan; listed first, no key needed.
const LOCAL: &[(&str, &str, &str)] = &[
    (
        "ollama",
        "Ollama (this computer)",
        "http://localhost:11434/v1",
    ),
    (
        "lmstudio-local",
        "LM Studio (this computer)",
        "http://127.0.0.1:1234/v1",
    ),
    ("vllm", "vLLM (this computer)", "http://localhost:8000/v1"),
    (
        "llama-cpp",
        "llama.cpp server (this computer)",
        "http://localhost:8080/v1",
    ),
    (
        "claude-code",
        "Claude Code (your Claude plan)",
        "cli:claude",
    ),
    ("codex", "Codex (your ChatGPT plan)", "cli:codex"),
];

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("the model catalog could not be read: {0}")]
    Parse(String),
    #[error("the model catalog could not be downloaded: {0}")]
    Download(String),
}

/// A provider to start a model from.
#[derive(Clone, Debug, Deserialize, Eq, schemars::JsonSchema, PartialEq, Serialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// Runs on this computer (no API key).
    pub local: bool,
    /// The environment variable the provider's key usually lives in.
    pub key_env: Option<String>,
    pub docs: Option<String>,
}

/// What the catalog knows about one model.
#[derive(Clone, Debug, Deserialize, Eq, schemars::JsonSchema, PartialEq, Serialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    /// Accepts images.
    pub vision: bool,
    /// Context window, in tokens.
    pub context: Option<u64>,
    /// The structured-output mode TATA should use with it.
    #[schemars(with = "String")]
    pub mode: StructuredMode,
}

const ENDPOINT: &str = "https://models.dev/api.json";

/// One provider, as far as TATA reads it.
#[derive(Debug, Default, Deserialize)]
struct RawProvider {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    api: Option<String>,
    /// The AI SDK package models.dev reaches it with; Anthropic's means
    /// `api` speaks Anthropic's protocol, not OpenAI's.
    #[serde(default)]
    npm: Option<String>,
    #[serde(default)]
    env: Vec<String>,
    #[serde(default)]
    doc: Option<String>,
    #[serde(default)]
    models: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Default, Deserialize)]
struct RawModel {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    attachment: Option<bool>,
    #[serde(default)]
    tool_call: Option<bool>,
    #[serde(default)]
    structured_output: Option<bool>,
    #[serde(default)]
    modalities: Option<RawModalities>,
    #[serde(default)]
    limit: Option<RawLimit>,
}

#[derive(Debug, Default, Deserialize)]
struct RawModalities {
    #[serde(default)]
    input: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RawLimit {
    #[serde(default)]
    context: Option<u64>,
}

/// A provider with the models that could be read.
struct Provider {
    raw: RawProvider,
    models: BTreeMap<String, ModelInfo>,
}

/// Reads a catalog, skipping entries that do not fit; `None` if it is not a
/// catalog at all.
fn parse(json: &[u8]) -> Option<BTreeMap<String, Provider>> {
    let top: BTreeMap<String, serde_json::Value> = serde_json::from_slice(json).ok()?;
    let providers: BTreeMap<String, Provider> = top
        .into_iter()
        .filter_map(|(key, value)| {
            let mut raw: RawProvider = serde_json::from_value(value).ok()?;
            if raw.id.is_empty() {
                raw.id.clone_from(&key);
            }
            let models = std::mem::take(&mut raw.models)
                .into_iter()
                .filter_map(|(key, value)| {
                    let mut m: RawModel = serde_json::from_value(value).ok()?;
                    if m.id.trim().is_empty() {
                        m.id.clone_from(&key);
                    }
                    Some((m.id.clone(), info(&m)))
                })
                .collect();
            Some((key, Provider { raw, models }))
        })
        .collect();
    (!providers.is_empty()).then_some(providers)
}

/// The catalog of providers and models, by provider id.
pub struct Catalog(BTreeMap<String, Provider>);

impl Catalog {
    /// The snapshot bundled with TATA.
    pub fn bundled() -> Self {
        let mut json = Vec::new();
        // The snapshot is checked by a test; an unreadable one gives an empty
        // catalog.
        let parsed = flate2::read::GzDecoder::new(SNAPSHOT)
            .read_to_end(&mut json)
            .ok()
            .and_then(|_| parse(&json));
        Self(parsed.unwrap_or_default())
    }

    /// A catalog saved by [`refresh`], or the bundled one.
    pub fn load(cache: Option<&Path>) -> Self {
        cache
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|json| parse(&json))
            .map_or_else(Self::bundled, Self)
    }

    /// Every preset: local servers first, then providers by name.
    pub fn presets(&self) -> Vec<Preset> {
        let mut out: Vec<Preset> = LOCAL
            .iter()
            .map(|(id, name, url)| Preset {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                base_url: (*url).to_owned(),
                local: true,
                key_env: None,
                docs: None,
            })
            .collect();
        let mut remote: Vec<Preset> = self
            .0
            .values()
            .map(|p| &p.raw)
            .filter_map(|p| {
                let base = match p.api.clone() {
                    Some(api) if p.npm.as_deref() == Some("@ai-sdk/anthropic") => {
                        openai_twin(&api)?
                    }
                    Some(api) => api,
                    None => OPENAI_COMPATIBLE
                        .iter()
                        .find(|(id, _)| *id == p.id)
                        .map(|(_, url)| (*url).to_owned())?,
                };
                Some(Preset {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    base_url: base.trim_end_matches('/').to_owned(),
                    local: base.contains("localhost") || base.contains("127.0.0.1"),
                    key_env: p.env.first().cloned(),
                    docs: p.doc.clone().filter(|d| !d.is_empty()),
                })
            })
            .collect();
        remote.sort_by_key(|p| p.name.to_lowercase());
        out.extend(remote);
        out
    }

    /// The preset whose base URL is `base_url`, if any.
    pub fn preset_for_url(&self, base_url: &str) -> Option<Preset> {
        let wanted = base_url.trim_end_matches('/');
        self.presets().into_iter().find(|p| p.base_url == wanted)
    }

    /// The catalog's models of a provider, by name.
    pub fn models(&self, preset_id: &str) -> Vec<ModelInfo> {
        let mut out: Vec<ModelInfo> = self
            .0
            .get(preset_id)
            .map_or_else(Vec::new, |p| p.models.values().cloned().collect());
        out.sort_by_key(|m| m.name.to_lowercase());
        out
    }

    /// What the catalog knows about `model` at `preset_id`, or about a model
    /// of that id at any provider (local servers run catalog models too).
    pub fn model(&self, preset_id: Option<&str>, model: &str) -> Option<ModelInfo> {
        if let Some(found) = preset_id
            .and_then(|id| self.0.get(id))
            .and_then(|p| p.models.get(model))
        {
            return Some(found.clone());
        }
        // e.g. "qwen3:14b" (Ollama) against "qwen3-14b"
        let key = normalize(model);
        self.0
            .values()
            .flat_map(|p| p.models.values())
            .find(|m| normalize(&m.id) == key)
            .cloned()
    }
}

fn normalize(id: &str) -> String {
    let base = id.rsplit('/').next().unwrap_or(id);
    base.to_lowercase()
        .replace([':', '_', '.'], "-")
        .trim_end_matches("-latest")
        .to_owned()
}

fn info(m: &RawModel) -> ModelInfo {
    let mode = if m.structured_output == Some(true) {
        StructuredMode::JsonSchema
    } else if m.tool_call == Some(true) {
        StructuredMode::ToolCall
    } else {
        StructuredMode::Json
    };
    ModelInfo {
        id: m.id.clone(),
        name: if m.name.is_empty() {
            m.id.clone()
        } else {
            m.name.clone()
        },
        vision: m.attachment == Some(true)
            || m.modalities
                .as_ref()
                .is_some_and(|x| x.input.iter().any(|i| i == "image")),
        context: m.limit.as_ref().and_then(|l| l.context).filter(|c| *c > 0),
        mode,
    }
}

/// Downloads the current catalog and saves it at `cache`, if it can be read.
pub async fn refresh(cache: &Path) -> Result<Catalog, CatalogError> {
    let body = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| CatalogError::Download(e.to_string()))?
        .get(ENDPOINT)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| CatalogError::Download(e.to_string()))?
        .bytes()
        .await
        .map_err(|e| CatalogError::Download(e.to_string()))?;
    let providers =
        parse(&body).ok_or_else(|| CatalogError::Parse("not a model catalog".to_owned()))?;
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(cache, &body).map_err(|e| CatalogError::Download(e.to_string()))?;
    Ok(Catalog(providers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_snapshot_has_presets_and_models() {
        let catalog = Catalog::bundled();
        let presets = catalog.presets();
        assert!(presets.len() > 50, "{} presets", presets.len());
        assert_eq!(presets[0].id, "ollama", "local servers first");
        let claude = presets.iter().position(|p| p.id == "claude-code").unwrap();
        assert!(presets[claude].local, "an agent needs no key");
        assert_eq!(presets[claude].base_url, "cli:claude");
        assert_eq!(presets[claude + 1].base_url, "cli:codex");
        let openai = presets.iter().find(|p| p.id == "openai").unwrap();
        assert_eq!(openai.base_url, "https://api.openai.com/v1");
        assert_eq!(openai.key_env.as_deref(), Some("OPENAI_API_KEY"));
        let minimax = presets
            .iter()
            .find(|p| p.id == "minimax-coding-plan")
            .unwrap();
        assert_eq!(minimax.base_url, "https://api.minimax.io/v1");
        assert!(
            presets.iter().all(|p| !p.base_url.contains("/anthropic")),
            "TATA speaks OpenAI's protocol only"
        );
        let deepseek = presets.iter().find(|p| p.id == "deepseek").unwrap();
        assert_ne!(catalog.models(&deepseek.id), []);
    }

    #[test]
    fn a_bad_entry_does_not_spoil_the_catalog() {
        let json = br#"{
            "good": {"id": "good", "name": "Good", "api": "https://good.example/v1",
                     "models": {"m": {"id": "m", "name": "M", "tool_call": true},
                                "Odd Name": {"id": "Odd Name"},
                                "broken": {"id": 42}}},
            "broken": {"name": 7}
        }"#;
        let catalog = Catalog(parse(json).unwrap());
        let presets = catalog.presets();
        assert!(presets.iter().any(|p| p.id == "good"));
        let models = catalog.models("good");
        assert_eq!(models.len(), 2, "{models:?}");
        assert_eq!(
            catalog.model(Some("good"), "m").unwrap().mode,
            StructuredMode::ToolCall
        );
    }

    #[test]
    fn models_are_found_across_naming_styles() {
        let catalog = Catalog::bundled();
        let found = catalog.models("openai");
        let first = &found[0];
        assert_eq!(
            catalog.model(Some("openai"), &first.id).unwrap().id,
            first.id
        );
        assert_eq!(normalize("library/qwen3:14b"), "qwen3-14b");
        assert_eq!(normalize("Qwen3.8:latest"), "qwen3-8");
    }
}
