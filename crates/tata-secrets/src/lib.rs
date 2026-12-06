//! Secrets in the operating system's keyring (macOS Keychain, Windows
//! Credential Manager, Secret Service on Linux), with the environment (and a
//! workspace `.env`, which the CLI loads) as a fallback for machines without a
//! keyring. Shared by the app, the CLI, and the MCP server.

use tata_core::provider::Provider;
use tata_pipeline::{EnvSecrets, KEYRING_LOCKED, SecretSource, Secrets};

const SERVICE: &str = "TATA";
const CANVAS: &str = "canvas-token";

fn entry(user: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, user).ok()
}

/// What the keyring holds for one secret.
enum Lookup {
    Found(String),
    Missing,
    /// Saved, but the keyring is locked (or refused access), so it cannot be
    /// read until someone unlocks it.
    Locked,
}

fn lookup(user: &str) -> Lookup {
    // No keyring at all (no Secret Service, say) counts as nothing saved:
    // the environment is the documented fallback there.
    let Some(entry) = entry(user) else {
        return Lookup::Missing;
    };
    match entry.get_password() {
        Ok(value) if !value.is_empty() => Lookup::Found(value),
        Err(keyring::Error::NoStorageAccess(_)) => Lookup::Locked,
        Ok(_) | Err(_) => Lookup::Missing,
    }
}

fn read(user: &str) -> Option<String> {
    match lookup(user) {
        Lookup::Found(value) => Some(value),
        Lookup::Missing | Lookup::Locked => None,
    }
}

/// Where a secret comes from: a readable keyring entry wins, then the
/// environment, then an entry the locked keyring holds back.
fn source_of(user: &str, in_environment: bool) -> Option<SecretSource> {
    let keyring = lookup(user);
    source(
        matches!(keyring, Lookup::Found(_)),
        in_environment,
        matches!(keyring, Lookup::Locked),
    )
}

/// Saving or removing a secret failed.
#[derive(Debug)]
pub struct StoreError(keyring::Error);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            keyring::Error::NoStorageAccess(_) => f.write_str(KEYRING_LOCKED),
            other => write!(f, "{other}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

fn provider_user(provider: &Provider) -> String {
    format!("provider:{}", provider.name)
}

/// Keyring-backed [`Secrets`].
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    pub fn set_canvas_token(token: &str) -> Result<(), StoreError> {
        store(CANVAS, token).map_err(StoreError)
    }

    pub fn set_provider_key(provider: &Provider, key: &str) -> Result<(), StoreError> {
        store(&provider_user(provider), key).map_err(StoreError)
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
        source_of(CANVAS, EnvSecrets.canvas_token().is_some())
    }

    fn provider_key_source(&self, provider: &Provider) -> Option<SecretSource> {
        source_of(
            &provider_user(provider),
            EnvSecrets.provider_key(provider).is_some(),
        )
    }
}

/// The keyring wins over the environment, as when reading; a locked entry
/// is named only when nothing readable stands in for it.
const fn source(in_keyring: bool, in_environment: bool, locked: bool) -> Option<SecretSource> {
    if in_keyring {
        Some(SecretSource::Keyring)
    } else if in_environment {
        Some(SecretSource::Environment)
    } else if locked {
        Some(SecretSource::LockedKeyring)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use tata_pipeline::SecretSource;

    #[test]
    fn the_keyring_is_named_before_the_environment() {
        assert_eq!(
            super::source(true, true, false),
            Some(SecretSource::Keyring)
        );
        assert_eq!(
            super::source(false, true, false),
            Some(SecretSource::Environment)
        );
        assert_eq!(super::source(false, false, false), None);
    }

    #[test]
    fn a_locked_keyring_is_named_only_when_nothing_else_is_readable() {
        assert_eq!(
            super::source(false, false, true),
            Some(SecretSource::LockedKeyring)
        );
        assert_eq!(
            super::source(false, true, true),
            Some(SecretSource::Environment)
        );
        assert!(!SecretSource::LockedKeyring.readable());
    }
}
