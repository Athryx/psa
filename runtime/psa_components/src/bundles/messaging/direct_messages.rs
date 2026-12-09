//! Private, attributed messages to a named agent in the same session.
use super::SessionMessaging;
use crate::{
    bundles::{Bundle, CleanupError, InstallError, Installer, session::SessionBundleHandle},
    codemode_functions::ToolFunction,
    tools::SendMessage,
};
use psa_agents::Agent;
use psa_store::Session;

pub struct DirectMessagesBundle {
    handle: SessionMessaging,
}

impl DirectMessagesBundle {
    pub fn with_session(session: &SessionBundleHandle) -> Self {
        Self {
            handle: session.messaging(),
        }
    }
}

impl Bundle for DirectMessagesBundle {
    fn label(&self) -> String {
        "DirectMessages".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_tool(SendMessage::with_handle(self.handle.clone()))?;
        installer.add_codemode_function(ToolFunction::new(SendMessage::with_handle(
            self.handle.clone(),
        )))?;
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}
