//! What a command can reach while it runs outside the agent loop.

use super::{BashFunctionEntry, ScopeRegistration};
use crate::{probes::ProbeHandle, runtime_handle::RuntimeHandle, supervisor::RuntimeError};
use psa::api::{AgentId, SessionId, events::Event};
use psa_shared::probe_transport::ProbeError;
use psa_store::{Agent, EventBatchItem, NewEvent, PrivateEvent, PrivateEventKind, Session};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Capabilities of one command invocation. Unlike `AgentContext`, it holds no
/// worker state: the agent may be inferring or running other tools meanwhile,
/// so agent and session snapshots are loaded on demand.
pub struct BashFunctionContext {
    runtime: RuntimeHandle,
    probe: Option<ProbeHandle>,
    scope: Arc<ScopeRegistration>,
    working_directory: PathBuf,
    staged: Mutex<Vec<PrivateEvent>>,
}

impl BashFunctionContext {
    pub(crate) fn new(
        runtime: RuntimeHandle,
        probe: Option<ProbeHandle>,
        scope: Arc<ScopeRegistration>,
        working_directory: PathBuf,
    ) -> Self {
        Self {
            runtime,
            probe,
            scope,
            working_directory,
            staged: Mutex::default(),
        }
    }

    pub fn agent_id(&self) -> AgentId {
        self.scope.agent_id
    }

    pub fn session_id(&self) -> SessionId {
        self.scope.session_id
    }

    /// Name of the bash session the command ran in.
    pub fn bash_session(&self) -> &str {
        &self.scope.bash_session
    }

    /// Tool call that started the bash session.
    pub fn tool_call_id(&self) -> Option<&str> {
        self.scope.tool_call_id.as_deref()
    }

    /// Working directory of the calling process, on the probe.
    pub fn working_directory(&self) -> &Path {
        &self.working_directory
    }

    pub fn runtime(&self) -> &RuntimeHandle {
        &self.runtime
    }

    /// The probe the session runs on.
    pub fn probe(&self) -> Result<&ProbeHandle, ProbeError> {
        self.probe.as_ref().ok_or(ProbeError::Disconnected)
    }

    /// Commands available in this bash session.
    pub fn bash_functions(&self) -> &[BashFunctionEntry] {
        &self.scope.functions
    }

    pub async fn load_agent(&self) -> Result<Agent, RuntimeError> {
        self.runtime
            .get_agent(self.scope.session_id, self.scope.agent_id)
            .await
    }

    pub async fn load_session(&self) -> Result<Session, RuntimeError> {
        self.runtime.get_session(self.scope.session_id).await
    }

    /// Append public events to the agent's transcript. While the agent runs,
    /// they are appended at its worker's next save point.
    pub async fn record_events(&self, events: Vec<NewEvent>) -> Result<Vec<Event>, RuntimeError> {
        let batch = events.into_iter().map(EventBatchItem::Public).collect();
        self.runtime
            .record_agent_events(self.scope.agent_id, batch)
            .await
    }

    /// Stage a private event to save with this call's `FunctionCall` event,
    /// replacing one of the same kind staged earlier. A call that stages
    /// events is recorded before its output is returned.
    pub fn stage_private_event(&self, event: PrivateEvent) {
        let mut staged = self.staged.lock().expect("staged private events lock");
        staged.retain(|existing| existing.kind() != event.kind());
        staged.push(event);
    }

    /// The agent's latest private event of this kind: staged by this call, or
    /// saved.
    pub async fn load_latest_private_event(
        &self,
        kind: PrivateEventKind,
    ) -> Result<Option<PrivateEvent>, RuntimeError> {
        let staged = {
            let staged = self.staged.lock().expect("staged private events lock");
            staged.iter().find(|event| event.kind() == kind).cloned()
        };
        if staged.is_some() {
            return Ok(staged);
        }
        self.runtime
            .load_latest_private_event(self.scope.agent_id, kind)
            .await
    }

    pub(crate) fn take_staged_private_events(&self) -> Vec<PrivateEvent> {
        std::mem::take(&mut *self.staged.lock().expect("staged private events lock"))
    }
}
