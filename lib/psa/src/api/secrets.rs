//! Named secrets that bundles use, such as service API keys. The server
//! stores them in its `auth.toml` and never returns their values.
use crate::api::BundleId;
use serde::{Deserialize, Serialize};

/// A secret the server's bundles can use, and whether it is configured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    /// Stable name, also its key in the `[secrets]` table of `auth.toml`.
    pub name: String,
    /// Short human-readable name, such as `Tavily API key`.
    pub label: String,
    /// What the secret is for.
    pub description: String,
    /// Environment variable that overrides the saved value, if any.
    pub env_var: Option<String>,
    /// Where to obtain the secret.
    pub help_url: Option<String>,
    /// Bundles that use the secret.
    pub used_by: Vec<BundleId>,
    /// Where the value in use comes from; `None` when it is not configured.
    pub source: Option<SecretSource>,
}

/// Where a configured secret's value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SecretSource {
    /// The server's environment, which overrides any saved value.
    Environment,
    /// The server's `auth.toml`.
    File,
}

/// Save or remove a secret. This request contains a secret and intentionally
/// does not implement Debug. `value` must be present: `None` (null) removes
/// the saved value; an environment variable, if set, still applies.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetSecret {
    pub name: String,
    #[serde(deserialize_with = "deserialize_value")]
    pub value: Option<String>,
}

/// Requires the field, so a request that omits it never removes a secret.
fn deserialize_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Option::<String>::deserialize(deserializer)
}
