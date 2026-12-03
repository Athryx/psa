//! Web search and page extraction backed by a search service. The service's
//! API key is a server secret read at each call, never bundle configuration.

pub mod tavily;

use super::{Bundle, CleanupError, InstallError, Installer};
use crate::codemode_functions::ToolFunction;
use crate::secrets::SecretStore;
use crate::tools::{WebExtract, WebSearch};
use psa::api::WebSearchBackend;
use psa_agents::Agent;
use psa_store::Session;
use tavily::Tavily;

/// Installs `web_search` and `web_extract` as tools and CodeMode functions,
/// sharing one service client. Owns no resources that need cleanup.
pub struct WebSearchBundle {
    tavily: Tavily,
}

impl WebSearchBundle {
    pub fn new(backend: WebSearchBackend, secrets: SecretStore) -> Self {
        match backend {
            WebSearchBackend::Tavily => Self::with_client(Tavily::new(secrets)),
        }
    }

    /// Use a configured client, for tests.
    pub fn with_client(tavily: Tavily) -> Self {
        Self { tavily }
    }
}

impl Bundle for WebSearchBundle {
    fn label(&self) -> String {
        "WebSearch".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_tool(WebSearch::new(self.tavily.clone()))?;
        installer.add_tool(WebExtract::new(self.tavily.clone()))?;
        installer.add_codemode_function(ToolFunction::new(WebSearch::new(self.tavily.clone())))?;
        installer.add_codemode_function(ToolFunction::new(WebExtract::new(self.tavily.clone())))?;
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}
