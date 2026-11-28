//! Secrets in the operating system's keyring (macOS Keychain, Windows
//! Credential Manager, Secret Service on Linux), with the environment as a
//! fallback so a workspace `.env` from the CLI keeps working.

use tata_core::provider::Provider;
use tata_pipeline::{EnvSecrets, Secrets};

const SERVICE: &str = "TATA";
const CANVAS: &str = "canvas-token";

fn entry(user: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, user).ok()
}

fn read(user: &str) -> Option<String> {
    entry(user)?.get_password().ok().filter(|s| !s.is_empty())
}

fn provider_user(provider: &Provider) -> String {
    format!("provider:{}", provider.name)
}

/// Keyring-backed [`Secrets`].
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyringSecrets;

#[expect(dead_code, reason = "used by the onboarding and provider screens")]
impl KeyringSecrets {
    pub fn set_canvas_token(token: &str) -> anyhow::Result<()> {
        store(CANVAS, token)
    }

    pub fn set_provider_key(provider: &Provider, key: &str) -> anyhow::Result<()> {
        store(&provider_user(provider), key)
    }
}

/// Saves (or, for an empty value, deletes) a secret.
#[expect(dead_code, reason = "used by the onboarding and provider screens")]
fn store(user: &str, value: &str) -> anyhow::Result<()> {
    let entry = keyring::Entry::new(SERVICE, user)?;
    if value.trim().is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    } else {
        Ok(entry.set_password(value.trim())?)
    }
}

impl Secrets for KeyringSecrets {
    fn canvas_token(&self) -> Option<String> {
        read(CANVAS).or_else(|| EnvSecrets.canvas_token())
    }

    fn provider_key(&self, provider: &Provider) -> Option<String> {
        read(&provider_user(provider)).or_else(|| EnvSecrets.provider_key(provider))
    }
}
