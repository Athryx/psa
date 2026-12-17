//! Probe-backed persistent bash sessions. No server environment or filesystem is used.
//!
//! With `functions` set, the bash functions other bundles install are exposed
//! in each session as commands (see `psa_agents::bash_functions`), with
//! `psa-help` to list them and a system prompt naming them.
//!
//! The probe supervises process groups and kills remaining descendants when the
//! leader exits. Unlike the Pi extension's 100ms post-exit idle timer, it cannot
//! preserve actively writing descendants after leader exit with the current API.
mod log;
mod session;
mod state;

use crate::{
    bash_functions::{PSA_HELP, PsaHelp},
    codemode_functions::ToolFunction,
    hooks::BashFunctionsHook,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

use super::{Bundle, CleanupError, HookStage, InstallError, Installer};
use crate::tools;
use psa::api::{AgentId, ProbeId, SessionId};
use psa_agents::{
    Agent,
    agent_context::AgentContext,
    bash_functions::{BashFunctionEntry, BashScopes, ScopeGuard, ScopeRegistration},
    cancellation::Cancellation,
    probes::ProbeHandle,
};
use psa_store::Session;

pub use state::BashHandle;

#[derive(Debug, thiserror::Error)]
pub enum BashError {
    #[error("Unknown bash session: {0}")]
    UnknownSession(String),
    #[error("Bash session {0} is already being polled")]
    Busy(String),
    #[error("Bash session {0} is not accepting stdin")]
    StdinClosed(String),
    #[error("Session name cannot be empty")]
    InvalidName,
    #[error("Bash session {0} already exists")]
    DuplicateName(String),
    #[error("Command interrupted")]
    Interrupted,
    #[error("Probe error: {0}")]
    Probe(String),
    #[error("{0}")]
    Other(String),
    #[error("Bash runtime is unavailable")]
    Unavailable,
}

impl From<psa_shared::probe_transport::ProbeError> for BashError {
    fn from(error: psa_shared::probe_transport::ProbeError) -> Self {
        Self::Probe(error.to_string())
    }
}

#[derive(Debug)]
pub struct CollectedOutput {
    pub name: String,
    /// None once the log was deleted after a clean foreground run.
    pub log_path: Option<PathBuf>,
    pub(crate) output: tools::bash::output::OutputSnapshot,
    pub elapsed: Duration,
    pub waited: Duration,
    pub running: bool,
    pub exit_code: Option<i32>,
    /// Signal that terminated the command, when it did not exit normally.
    pub signal: Option<i32>,
    pub error: Option<String>,
    /// This call (close_bash) killed the process.
    pub stopped: bool,
    /// The command had ended before this call; any output is what was left unread.
    pub already_finished: bool,
}

impl CollectedOutput {
    pub fn output_text(&self) -> &str {
        &self.output.content
    }
    pub fn was_truncated(&self) -> bool {
        self.output.truncation.truncated
    }
}

/// Commands a new session exposes, registered once the session has a name.
pub struct SessionCommands {
    scopes: BashScopes,
    probe_id: ProbeId,
    agent_id: AgentId,
    session_id: SessionId,
    tool_call_id: Option<String>,
    functions: Arc<[BashFunctionEntry]>,
}

impl SessionCommands {
    /// The agent's commands, unless `psa-help` is all it has.
    pub fn for_agent(context: &AgentContext<'_>) -> Option<Self> {
        let functions = context.bash_functions();
        if !functions.iter().any(|entry| entry.name() != PSA_HELP) {
            return None;
        }
        Some(Self {
            scopes: context.runtime().bash_scopes().clone(),
            probe_id: context.session().probe_id,
            agent_id: context.agent().id,
            session_id: context.session().id,
            tool_call_id: context.tool_call_id().map(str::to_owned),
            functions: Arc::clone(functions),
        })
    }

    fn register(self, bash_session: String) -> ScopeGuard {
        self.scopes.register(ScopeRegistration {
            probe_id: self.probe_id,
            agent_id: self.agent_id,
            session_id: self.session_id,
            bash_session,
            tool_call_id: self.tool_call_id,
            functions: self.functions,
        })
    }
}

/// The owner is deliberately not Clone; installed tools share only its mailbox.
pub struct BashBundle {
    runtime: state::Runtime,
    functions: bool,
}

impl Default for BashBundle {
    fn default() -> Self {
        Self::new()
    }
}

impl BashBundle {
    /// Bash sessions without bash functions.
    pub fn new() -> Self {
        Self::with_functions(false)
    }

    /// Bash sessions that expose the agent's bash functions when `functions`.
    pub fn with_functions(functions: bool) -> Self {
        Self {
            runtime: state::Runtime::new(),
            functions,
        }
    }

    pub fn handle(&self) -> BashHandle {
        self.runtime.handle()
    }
}

impl Bundle for BashBundle {
    fn label(&self) -> String {
        "Bash".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        let handle = self.runtime.handle();
        installer.add_tool(tools::Bash::with_handle(handle.clone()))?;
        installer.add_tool(tools::InteractBash::with_handle(handle.clone()))?;
        installer.add_tool(tools::CloseBash::with_handle(handle.clone()))?;
        installer
            .add_codemode_function(ToolFunction::new(tools::Bash::with_handle(handle.clone())))?;
        installer.add_codemode_function(ToolFunction::new(tools::InteractBash::with_handle(
            handle.clone(),
        )))?;
        installer
            .add_codemode_function(ToolFunction::new(tools::CloseBash::with_handle(handle)))?;
        if !self.functions {
            return Ok(());
        }

        installer.expose_bash_functions();
        installer.add_bash_function(PsaHelp)?;
        // Runs after every bundle has registered its commands.
        installer.add_hook(HookStage::AgentCreate, BashFunctionsHook);
        Ok(())
    }

    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        self.runtime.shutdown().await
    }

    fn cleanup_timeout(&self) -> Duration {
        Duration::from_secs(10)
    }
}

// Imported here so the backend's interface remains visible to sibling modules.
use self::session::Collect;

#[cfg(test)]
#[path = "../../tests/bundles/bash/tests.rs"]
mod tests;
