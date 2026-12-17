//! The session message board: posts every agent with this bundle can read,
//! delivered as messages to the agents they mention. The same operations are
//! offered as a tool, CodeMode functions, and bash functions (see `board`).
use super::SessionMessaging;
use crate::{
    bash_functions,
    bundles::{Bundle, CleanupError, InstallError, Installer, session::SessionBundleHandle},
    codemode_functions::{
        ToolFunction, board_messages::BoardMessages, new_board_messages::NewBoardMessages,
    },
    tools::PostMessage,
};
use psa_agents::Agent;
use psa_store::Session;

pub struct MessageBoardBundle {
    handle: SessionMessaging,
}

impl MessageBoardBundle {
    pub fn with_session(session: &SessionBundleHandle) -> Self {
        Self {
            handle: session.messaging(),
        }
    }
}

impl Bundle for MessageBoardBundle {
    fn label(&self) -> String {
        "MessageBoard".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_tool(PostMessage::with_handle(self.handle.clone()))?;
        installer.add_codemode_function(ToolFunction::new(PostMessage::with_handle(
            self.handle.clone(),
        )))?;
        installer.add_codemode_function(BoardMessages)?;
        installer.add_codemode_function(NewBoardMessages)?;
        installer.add_bash_function(bash_functions::BoardMessages)?;
        installer.add_bash_function(bash_functions::NewBoardMessages)?;
        installer.add_bash_function(bash_functions::PostMessage::with_handle(
            self.handle.clone(),
        ))?;
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}
