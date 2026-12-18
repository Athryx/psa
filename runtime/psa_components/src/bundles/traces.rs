use super::{Bundle, CleanupError, InstallError, Installer};
use crate::tools::{ExportTrace, ListSessions};
use psa_agents::Agent;
use psa_store::Session;

/// Installs session listing and trace export as CodeMode functions, documented
/// through `help` rather than the system prompt, and as the bash commands
/// `list-sessions` and `export-trace`. Owns no resources.
#[derive(Default)]
pub struct TracesBundle;

impl Bundle for TracesBundle {
    fn label(&self) -> String {
        "Traces".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_help_only_codemode_function(ListSessions)?;
        installer.add_help_only_codemode_function(ExportTrace)?;
        installer.add_bash_function(ListSessions)?;
        installer.add_bash_function(ExportTrace)?;
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}
