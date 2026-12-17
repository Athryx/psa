//! Per-invocation capabilities shared by hooks and tools.

use super::{
    Agent, AgentError, agent_manager::AgentManagerState, agent_projection::AgentProjection,
    client_queries::ClientQueryError, runtime_handle::RuntimeHandle,
};
use crate::{cancellation::Cancellation, probes::ProbeHandle};
use psa::api::{EventEnvelope, events::*};
use psa_shared::probe_transport::ProbeError;
use psa_store::{
    Database, DbError, EventBatchItem, InferenceResultEvents, PrivateEvent, PrivateEventKind,
    Session,
};
use psa_store::{EventRange, NewEvent};

/// Invocation capabilities with either borrowed hook state or owned tool snapshots.
/// Lifecycle hooks also run when the session's probe is offline.
/// Trace queries are scoped to this agent, including inherited fork history.
/// Session/agent changes made through `RuntimeHandle` follow the normal manager API.
/// Tool snapshots remain stable except for agent/projection updates from their
/// own save replies; only the worker mutates authoritative state.
pub struct AgentContext<'a> {
    state: ContextState<'a>,
    probe: Option<&'a ProbeHandle>,
    sessions: &'a RuntimeHandle,
    /// Private events staged for the tool result of this invocation, shared
    /// with its nested invocations. Hook contexts have none.
    staged: Option<StagedPrivateEvents>,
}

type StagedPrivateEvents = std::sync::Arc<std::sync::Mutex<Vec<PrivateEvent>>>;

enum ContextState<'a> {
    Borrowed(&'a mut AgentManagerState),
    Invocation(InvocationSnapshot),
}

/// Owned, stable invocation view. A batch shares its immutable base projection;
/// only save replies replace the saving invocation's agent/projection snapshot.
#[doc(hidden)]
#[allow(private_interfaces)]
#[derive(Clone)]
pub struct InvocationSnapshot {
    pub agent: Agent,
    pub session: Session,
    pub definition: psa::api::AgentDefinition,
    pub projection: std::sync::Arc<AgentProjection>,
    pub tools: crate::tools::Tools,
    pub codemode_functions: std::sync::Arc<[crate::codemode_functions::CodeModeEntry]>,
    pub bash_functions: std::sync::Arc<[crate::bash_functions::BashFunctionEntry]>,
    /// Tool call this invocation runs, shared with its nested invocations.
    pub tool_call_id: Option<String>,
    pub database: Database,
    pub saves: actors::UnboundedMailboxHandle<super::agent_manager::tool_execution::SaveRequest>,
}

impl<'a> AgentContext<'a> {
    #[doc(hidden)]
    pub fn invocation(
        snapshot: InvocationSnapshot,
        probe: &'a ProbeHandle,
        sessions: &'a RuntimeHandle,
    ) -> Self {
        Self {
            state: ContextState::Invocation(snapshot),
            probe: Some(probe),
            sessions,
            staged: Some(StagedPrivateEvents::default()),
        }
    }

    fn database(&self) -> &Database {
        match &self.state {
            ContextState::Borrowed(state) => state.database(),
            ContextState::Invocation(snapshot) => &snapshot.database,
        }
    }
    #[doc(hidden)]
    pub fn new(
        state: &'a mut AgentManagerState,
        probe: &'a ProbeHandle,
        sessions: &'a RuntimeHandle,
    ) -> Self {
        Self::with_optional_probe(state, Some(probe), sessions)
    }

    #[doc(hidden)]
    pub fn with_optional_probe(
        state: &'a mut AgentManagerState,
        probe: Option<&'a ProbeHandle>,
        sessions: &'a RuntimeHandle,
    ) -> Self {
        Self {
            state: ContextState::Borrowed(state),
            probe,
            sessions,
            staged: None,
        }
    }

    pub fn agent(&self) -> &Agent {
        match &self.state {
            ContextState::Borrowed(state) => state.agent(),
            ContextState::Invocation(snapshot) => &snapshot.agent,
        }
    }

    pub fn session(&self) -> &Session {
        match &self.state {
            ContextState::Borrowed(state) => state.session(),
            ContextState::Invocation(snapshot) => &snapshot.session,
        }
    }

    pub(crate) fn update_session(&mut self, session: Session) {
        match &mut self.state {
            ContextState::Borrowed(state) => state.update_session(session),
            ContextState::Invocation(_) => {}
        }
    }

    pub fn definition(&self) -> &psa::api::AgentDefinition {
        match &self.state {
            ContextState::Borrowed(state) => state.definition(),
            ContextState::Invocation(snapshot) => &snapshot.definition,
        }
    }

    pub fn tools(&self) -> &[Box<dyn crate::tools::DynTool>] {
        match &self.state {
            ContextState::Borrowed(state) => state.tools(),
            ContextState::Invocation(snapshot) => &snapshot.tools,
        }
    }

    pub fn codemode_functions(&self) -> &[crate::codemode_functions::CodeModeEntry] {
        match &self.state {
            ContextState::Borrowed(state) => state.codemode_functions(),
            ContextState::Invocation(snapshot) => &snapshot.codemode_functions,
        }
    }

    /// Commands the agent's bash sessions expose, shared so sessions can keep
    /// offering them after this invocation ends.
    pub fn bash_functions(&self) -> &std::sync::Arc<[crate::bash_functions::BashFunctionEntry]> {
        match &self.state {
            ContextState::Borrowed(state) => state.bash_functions(),
            ContextState::Invocation(snapshot) => &snapshot.bash_functions,
        }
    }

    /// The tool call this invocation runs; `None` in hooks.
    pub fn tool_call_id(&self) -> Option<&str> {
        match &self.state {
            ContextState::Borrowed(_) => None,
            ContextState::Invocation(snapshot) => snapshot.tool_call_id.as_deref(),
        }
    }

    /// Create an independent snapshot for a nested concurrent invocation.
    /// Hook contexts cannot create children: their worker is not polling save requests.
    /// Cancellation of the nested operation remains the caller's responsibility.
    pub fn child_invocation(&self) -> Option<AgentContext<'_>> {
        let ContextState::Invocation(snapshot) = &self.state else {
            return None;
        };
        Some(AgentContext {
            state: ContextState::Invocation(snapshot.clone()),
            probe: self.probe,
            sessions: self.sessions,
            staged: self.staged.clone(),
        })
    }

    /// Stage a private event to save with this invocation's tool result,
    /// replacing one of the same kind staged earlier. Nested invocations, such
    /// as CodeMode function calls, share their tool call's staged events. The
    /// tool's own output wins over a staged event of the same kind.
    pub fn stage_private_event(&self, event: PrivateEvent) -> Result<(), String> {
        let staged = self
            .staged
            .as_ref()
            .ok_or("Private events can only be staged by a tool invocation")?;
        let mut staged = staged.lock().expect("staged private events lock");
        staged.retain(|existing| existing.kind() != event.kind());
        staged.push(event);
        Ok(())
    }

    /// The private event of this kind staged so far in this invocation.
    pub fn staged_private_event(&self, kind: PrivateEventKind) -> Option<PrivateEvent> {
        let staged = self
            .staged
            .as_ref()?
            .lock()
            .expect("staged private events lock");
        staged.iter().find(|event| event.kind() == kind).cloned()
    }

    /// Remove and return every staged private event.
    pub(crate) fn take_staged_private_events(&self) -> Vec<PrivateEvent> {
        self.staged.as_ref().map_or_else(Vec::new, |staged| {
            std::mem::take(&mut *staged.lock().expect("staged private events lock"))
        })
    }

    pub fn projection(&self) -> &AgentProjection {
        match &self.state {
            ContextState::Borrowed(state) => state.context(),
            ContextState::Invocation(snapshot) => &snapshot.projection,
        }
    }

    /// The invocation's connection, or `Disconnected` for offline lifecycle hooks.
    pub fn probe(&self) -> Result<&ProbeHandle, ProbeError> {
        self.probe.ok_or(ProbeError::Disconnected)
    }

    pub fn runtime(&self) -> &RuntimeHandle {
        self.sessions
    }

    /// Ask connected clients using this invocation's session and agent scope.
    /// Available to lifecycle hooks even when the probe is offline.
    pub async fn query_client(
        &self,
        query: psa::api::ClientQuery,
        cancellation: &mut Cancellation,
    ) -> Result<psa::api::ClientQueryResponse, ClientQueryError> {
        self.sessions
            .client_queries()
            .query(self.session().id, self.agent().id, query, cancellation)
            .await
    }

    pub(crate) async fn finish_persistence(&mut self) -> Result<(), AgentError> {
        if let ContextState::Borrowed(state) = &mut self.state {
            state.finish_persistence().await?;
        }
        Ok(())
    }

    /// Persist and publish events, updating the worker's projection and status.
    /// Tool responses are constructed and persisted separately by the worker.
    pub async fn save_events(&mut self, events: &[NewEvent]) -> Result<Vec<Event>, AgentError> {
        let batch = events.iter().cloned().map(EventBatchItem::Public).collect();
        self.save_owned_event_batch(batch).await
    }

    /// Atomically save public events and private attachments. Only public events
    /// are returned or published; private items attach to the preceding public item.
    pub async fn save_event_batch(
        &mut self,
        events: &[EventBatchItem],
    ) -> Result<Vec<Event>, AgentError> {
        self.save_owned_event_batch(events.to_vec()).await
    }

    async fn save_owned_event_batch(
        &mut self,
        events: Vec<EventBatchItem>,
    ) -> Result<Vec<Event>, AgentError> {
        match &mut self.state {
            ContextState::Borrowed(state) => state.persist_event_batch(events).await,
            ContextState::Invocation(snapshot) => {
                let saved = snapshot
                    .saves
                    .request(|reply| super::agent_manager::tool_execution::SaveRequest {
                        events,
                        reply,
                    })
                    .await
                    .map_err(|_| AgentError::SupervisorUnavailable)??;
                snapshot.agent = saved.agent;
                snapshot.projection = saved.projection;
                Ok(saved.events)
            }
        }
    }

    /// Load this agent's newest durable result, following its complete logical history.
    pub async fn load_last_result(
        &self,
    ) -> Result<Option<psa::api::ResultRecord>, super::supervisor::RuntimeError> {
        self.sessions
            .load_last_result(self.session().id, self.agent().id)
            .await
    }

    /// Load this agent's newest `limit` durable results, including visible ancestry.
    pub async fn load_last_results(
        &self,
        limit: u32,
    ) -> Result<Vec<psa::api::ResultRecord>, super::supervisor::RuntimeError> {
        self.sessions
            .load_last_results(self.session().id, self.agent().id, limit)
            .await
    }

    pub async fn load_events(&self, range: EventRange) -> Result<Vec<Event>, DbError> {
        let mut cursor = self.database().read().await?;
        let events = cursor.load_events(self.agent().id, range).await?;
        cursor.close().await?;
        Ok(events)
    }

    /// Load the latest private event of this kind visible to the current agent.
    pub async fn load_latest_private_event(
        &self,
        kind: psa_store::PrivateEventKind,
    ) -> Result<Option<psa_store::PrivateEvent>, DbError> {
        let mut cursor = self.database().read().await?;
        let event = cursor
            .load_latest_private_event(self.agent().id, None, kind)
            .await?;
        cursor.close().await?;
        Ok(event)
    }

    pub async fn load_private_event_at(
        &self,
        event: EventId,
        kind: psa_store::PrivateEventKind,
    ) -> Result<Option<psa_store::PrivateEvent>, DbError> {
        let mut cursor = self.database().read().await?;
        let private = cursor
            .load_private_event_at(self.agent().id, event, kind)
            .await?;
        cursor.close().await?;
        Ok(private)
    }

    pub async fn load_all_events(&self) -> Result<Vec<Event>, DbError> {
        let mut cursor = self.database().read().await?;
        let events = cursor.load_all_events(self.agent().id).await?;
        cursor.close().await?;
        Ok(events)
    }

    pub async fn load_context_window(&self) -> Result<Vec<Event>, DbError> {
        let mut cursor = self.database().read().await?;
        let events = cursor.load_context_window(self.agent().id).await?;
        cursor.close().await?;
        Ok(events)
    }

    pub async fn load_events_since_last_inference(&self) -> Result<Option<Vec<Event>>, DbError> {
        let mut cursor = self.database().read().await?;
        let events = cursor
            .load_events_since_last_inference(self.agent().id)
            .await?;
        cursor.close().await?;
        Ok(events)
    }

    pub async fn load_last_inference_result(
        &self,
    ) -> Result<Option<InferenceResultEvents>, DbError> {
        let mut cursor = self.database().read().await?;
        let result = cursor.load_last_inference_result(self.agent().id).await?;
        cursor.close().await?;
        Ok(result)
    }

    pub async fn load_agent_envelopes(
        &self,
        range: EventRange,
    ) -> Result<Vec<EventEnvelope>, DbError> {
        let mut cursor = self.database().read().await?;
        let events = cursor
            .load_agent_envelopes(self.session().id, self.agent().id, range)
            .await?;
        cursor.close().await?;
        Ok(events)
    }
}
