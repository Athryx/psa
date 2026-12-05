//! Reloading `config.toml` and `auth.toml` into a running server. Settings
//! that only take effect at startup are reported instead of applied.

use crate::{
    config::{ConfigError, RestartSettings, default_sandbox_image, load_server_config},
    config_registry::ConfigRegistry,
};
use psa::api;
use psa_agents::runtime_handle::RuntimeHandle;
use psa_models::{AuthError, ProviderRegistry};
use std::{
    path::PathBuf,
    sync::{Arc, RwLock},
};

#[derive(Debug, thiserror::Error)]
pub enum ReloadError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Auth(#[from] AuthError),
}

/// Client-visible server options, shared so a reload reaches every request.
#[derive(Clone)]
pub struct SharedClientConfig(Arc<RwLock<api::ClientConfig>>);

impl SharedClientConfig {
    pub fn get(&self) -> api::ClientConfig {
        self.0.read().expect("client config lock poisoned").clone()
    }

    fn set(&self, config: api::ClientConfig) {
        *self.0.write().expect("client config lock poisoned") = config;
    }
}

impl From<api::ClientConfig> for SharedClientConfig {
    fn from(config: api::ClientConfig) -> Self {
        Self(Arc::new(RwLock::new(config)))
    }
}

/// Where a running server's configuration came from.
#[derive(Debug, Clone)]
pub struct ConfigFiles {
    pub config_path: PathBuf,
    pub restart_settings: RestartSettings,
}

/// The holders of every setting a reload changes.
#[derive(Clone)]
pub struct ConfigReloader {
    pub(crate) files: ConfigFiles,
    pub(crate) providers: ProviderRegistry,
    pub(crate) configuration: ConfigRegistry,
    pub(crate) runtime: RuntimeHandle,
    pub(crate) client_config: SharedClientConfig,
}

impl ConfigReloader {
    /// Both files are read and validated before anything changes, so an
    /// invalid file leaves the running settings as they were.
    pub async fn reload(&self) -> Result<api::ReloadedConfig, ReloadError> {
        let config = load_server_config(&self.files.config_path).await?;
        self.providers.reload_auth().await?;

        let restart_required = self
            .files
            .restart_settings
            .list_changes(&RestartSettings::new(&config));
        self.providers
            .set_max_concurrent_decisions(config.decisions.max_concurrent_calls);
        self.runtime
            .set_default_model_config(config.session_defaults.clone());
        self.client_config.set(api::ClientConfig {
            default_agent_name: config.default_agent_name.clone(),
            default_sandbox_image: default_sandbox_image(&config),
        });
        self.configuration.set_agent_defaults(config.agent_defaults);

        Ok(api::ReloadedConfig { restart_required })
    }
}

#[cfg(test)]
#[path = "tests/config_reload/tests.rs"]
mod tests;
