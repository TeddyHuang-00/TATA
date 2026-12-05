//! Secrets in the operating system's keyring (macOS Keychain, Windows
//! Credential Manager, Secret Service on Linux), with the environment (and a
//! workspace `.env`, which the CLI loads) as a fallback for machines without a
//! keyring. Shared by the app, the CLI, and the MCP server.

use tata_core::provider::Provider;
use tata_pipeline::{EnvSecrets, SecretSource, Secrets};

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
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    pub fn set_canvas_token(token: &str) -> Result<(), keyring::Error> {
        store(CANVAS, token)
    }

    pub fn set_provider_key(provider: &Provider, key: &str) -> Result<(), keyring::Error> {
        store(&provider_user(provider), key)
    }
}

/// Saves (or, for an empty value, deletes) a secret.
fn store(user: &str, value: &str) -> Result<(), keyring::Error> {
    let entry = keyring::Entry::new(SERVICE, user)?;
    if value.trim().is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e),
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

    fn canvas_token_source(&self) -> Option<SecretSource> {
        source(read(CANVAS).is_some(), EnvSecrets.canvas_token().is_some())
    }

    fn provider_key_source(&self, provider: &Provider) -> Option<SecretSource> {
        source(
            read(&provider_user(provider)).is_some(),
            EnvSecrets.provider_key(provider).is_some(),
        )
    }
}

/// The keyring wins over the environment, as when reading.
const fn source(in_keyring: bool, in_environment: bool) -> Option<SecretSource> {
    if in_keyring {
        Some(SecretSource::Keyring)
    } else if in_environment {
        Some(SecretSource::Environment)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use tata_pipeline::SecretSource;

    #[test]
    fn the_keyring_is_named_before_the_environment() {
        assert_eq!(super::source(true, true), Some(SecretSource::Keyring));
        assert_eq!(super::source(false, true), Some(SecretSource::Environment));
        assert_eq!(super::source(false, false), None);
    }
}
