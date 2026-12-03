//! The secrets the built-in bundles use. Values live in the server's
//! [`SecretStore`]; this list lets clients show and set them before any is
//! configured.

use psa::api::BundleId;
pub use psa_models::{Secret, SecretSpec, SecretStore};

/// Tavily API key for the WebSearch bundle.
pub const TAVILY_API_KEY: SecretSpec = SecretSpec {
    name: "tavily_api_key",
    label: "Tavily API key",
    description: "Used by the WebSearch bundle to search the web and extract pages with Tavily.",
    env_var: Some("TAVILY_API_KEY"),
    help_url: Some("https://app.tavily.com"),
    used_by: &[BundleId::WebSearch],
};

/// Every secret a built-in bundle uses.
pub const SECRET_SPECS: &[SecretSpec] = &[TAVILY_API_KEY];

/// The built-in secret with this name.
pub fn secret_spec(name: &str) -> Option<&'static SecretSpec> {
    SECRET_SPECS.iter().find(|spec| spec.name == name)
}
