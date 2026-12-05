//! Named secrets that bundles use, such as service API keys. Values come
//! from the server's environment or the `[secrets]` table of `auth.toml`
//! and never leave the server.

use crate::providers::AuthError;
use psa::api::{BundleId, SecretInfo, SecretSource};
use psa_config::auth;
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, RwLock},
};

/// A secret that a bundle uses. Bundles declare these statically so clients
/// can list them before any is configured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretSpec {
    /// Key in the `[secrets]` table, a lowercase identifier.
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// Environment variable that overrides the saved value.
    pub env_var: Option<&'static str>,
    pub help_url: Option<&'static str>,
    pub used_by: &'static [BundleId],
}

/// A secret value. Intentionally does not implement Debug or Display.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

type Environment = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Saved secrets and the environment that overrides them. Cheap to clone;
/// clones share the saved values.
#[derive(Clone)]
pub struct SecretStore {
    saved: Arc<RwLock<BTreeMap<String, String>>>,
    auth_path: Option<PathBuf>,
    environment: Environment,
}

impl Default for SecretStore {
    fn default() -> Self {
        Self::new(BTreeMap::new())
    }
}

impl SecretStore {
    /// A store holding `saved` values that cannot be changed until it is
    /// given an auth file with [`Self::with_auth_path`].
    pub fn new(saved: BTreeMap<String, String>) -> Self {
        Self {
            saved: Arc::new(RwLock::new(saved)),
            auth_path: None,
            environment: Arc::new(|name| std::env::var(name).ok()),
        }
    }

    /// Read secrets from an auth file's contents.
    pub fn parse(contents: &str) -> Result<Self, AuthError> {
        Ok(Self::new(auth::parse_secrets(contents)?))
    }

    pub fn with_auth_path(mut self, path: PathBuf) -> Self {
        self.auth_path = Some(path);
        self
    }

    /// Replace the environment lookup, for tests.
    pub fn with_environment(
        mut self,
        environment: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        self.environment = Arc::new(environment);
        self
    }

    /// The secret's value and where it comes from. The environment wins over
    /// the saved value; blank environment values are ignored.
    pub fn get(&self, spec: &SecretSpec) -> Option<(Secret, SecretSource)> {
        let from_environment = spec
            .env_var
            .and_then(|name| (self.environment)(name))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if let Some(value) = from_environment {
            return Some((Secret(value), SecretSource::Environment));
        }

        self.read_saved()
            .get(spec.name)
            .map(|value| (Secret(value.clone()), SecretSource::File))
    }

    /// Configuration status of a secret, without its value.
    pub fn info(&self, spec: &SecretSpec) -> SecretInfo {
        SecretInfo {
            name: spec.name.into(),
            label: spec.label.into(),
            description: spec.description.into(),
            env_var: spec.env_var.map(Into::into),
            help_url: spec.help_url.map(Into::into),
            used_by: spec.used_by.to_vec(),
            source: self.get(spec).map(|(_, source)| source),
        }
    }

    /// Save a secret to the auth file, or remove it for `None`. Surrounding
    /// whitespace is trimmed. A malformed file is never repaired or overwritten.
    pub async fn set(
        &self,
        spec: &SecretSpec,
        value: Option<&str>,
    ) -> Result<SecretInfo, AuthError> {
        let value = value.map(str::trim);
        if value.is_some_and(|value| value.is_empty() || value.contains(['\r', '\n'])) {
            return Err(AuthError::InvalidCredential);
        }
        let path = self.auth_path.as_ref().ok_or(AuthError::Unavailable)?;

        let _lock = psa_shared::local_config::lock(path).await?;
        let text = auth::read_optional(path).await?;
        auth::parse_provider_credentials(&text)?;
        auth::parse_secrets(&text)?;
        let mut document = auth::parse_document(&text)?;
        auth::validate_existing_keys(&document)?;

        auth::apply_secret(&mut document, spec.name, value)?;
        let updated = auth::parse_secrets(&document.to_string())?;
        auth::write_document(path, &document).await?;
        *self.saved.write().expect("secret store lock poisoned") = updated;
        Ok(self.info(spec))
    }

    /// Replace the saved values with ones re-read from the auth file.
    pub(crate) fn replace_saved(&self, saved: BTreeMap<String, String>) {
        *self.saved.write().expect("secret store lock poisoned") = saved;
    }

    fn read_saved(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, String>> {
        self.saved.read().expect("secret store lock poisoned")
    }
}

#[cfg(test)]
#[path = "tests/secrets/tests.rs"]
mod tests;
