//! Per-invocation capabilities shared by hooks, tools, CodeMode functions and
//! bash functions.

use super::{
    Agent, AgentError,
    agent_manager::{
        AgentManagerState,
        tool_execution::{SaveRequest, SavedEvents},
    },
    client_queries::ClientQueryError,
    runtime_handle::RuntimeHandle,
    supervisor::RuntimeError,
};
use crate::{bash_functions::BashCall, cancellation::Cancellation, probes::ProbeHandle};
use llm_api::providers::ModelConfig;
use psa::api::{EventEnvelope, events::*};
use psa_shared::probe_transport::ProbeError;
use psa_store::{
    Database, DbError, EventBatchItem, InferenceResultEvents, PrivateEvent, PrivateEventKind,
    Session,
};
use psa_store::{EventRange, NewEvent};

/// Invocation capabilities with either borrowed hook state or an owned snapshot.
///
/// Hooks borrow the worker's state. Tools, CodeMode functions and bash
/// functions see a snapshot of the agent, session and model taken when the call
/// started; they load transcript events explicitly when they need them. Only their own saves and [`AgentContext::refresh`] update it;
/// only the worker mutates authoritative state.
///
/// Lifecycle hooks also run when the session's probe is offline.
/// Trace queries are scoped to this agent, including inherited fork history.
/// Session/agent changes made through `RuntimeHandle` follow the normal manager API.
pub struct AgentContext<'a> {
    state: ContextState<'a>,
    probe: Option<&'a ProbeHandle>,
    sessions: &'a RuntimeHandle,
    /// Private events staged for this call, shared with its nested calls: saved
    /// with a tool call's result, or with a bash function's `FunctionCall`
    /// event. Hook contexts have none.
    staged: Option<StagedPrivateEvents>,
    /// Where a bash function was called from; `None` for other calls.
    bash_call: Option<std::sync::Arc<BashCall>>,
    /// The CodeMode or bash function call this context runs, as recorded in
    /// its `FunctionCall` event; `None` for tool calls and hooks.
    function_call_id: Option<String>,
}

type StagedPrivateEvents = std::sync::Arc<std::sync::Mutex<Vec<PrivateEvent>>>;

enum ContextState<'a> {
    Borrowed(&'a mut AgentManagerState),
    Invocation(InvocationSnapshot),
}

/// Owned, stable invocation view. Only save replies and refreshes replace the
/// invocation's agent, session and model.
#[doc(hidden)]
#[allow(private_interfaces)]
#[derive(Clone)]
pub struct InvocationSnapshot {
    pub agent: Agent,
    pub session: Session,
    pub definition: psa::api::AgentDefinition,
    /// The model of the agent's current context; `None` before its first.
    pub model_config: Option<ModelConfig>,
    pub tools: crate::tools::Tools,
    pub codemode_functions: crate::codemode_functions::CodeModeFunctions,
    pub bash_functions: crate::bash_functions::BashFunctions,
    /// Tool call this invocation runs, shared with its nested invocations.
    pub tool_call_id: Option<String>,
    pub database: Database,
    pub saves: SaveRoute,
}

/// How an invocation's saves reach the agent's event stream.
#[doc(hidden)]
#[allow(private_interfaces)]
#[derive(Clone)]
pub enum SaveRoute {
    /// The worker running this tool call saves them between its invocations.
    Worker(actors::UnboundedMailboxHandle<SaveRequest>),
    /// Calls from outside the agent loop, such as bash functions, save through
    /// the runtime: by the agent's worker if one runs, otherwise directly.
    /// Status changes are refused, since no tool call is there to act on them.
    Runtime,
}

impl InvocationSnapshot {
    /// The agent's committed state, with the functions installed for it.
    /// Reads only indexed markers, never the transcript.
    pub(crate) async fn load(
        database: Database,
        agent: psa::api::AgentId,
        functions: InstalledFunctions,
        tool_call_id: Option<String>,
    ) -> Result<Self, AgentError> {
        let mut cursor = database.read().await?;
        let agent = cursor.get_agent(agent).await?;
        let session = cursor.get_session(agent.session_id).await?;
        let definition = cursor.get_agent_definition(agent.definition_id).await?;
        let model_config = cursor
            .load_agent_context_state(agent.session_id, agent.id)
            .await?
            .model_config;
        cursor.close().await?;
        Ok(Self {
            agent,
            session,
            definition,
            model_config,
            tools: functions.tools,
            codemode_functions: functions.codemode_functions,
            bash_functions: functions.bash_functions,
            tool_call_id,
            database,
            saves: SaveRoute::Runtime,
        })
    }

    fn apply_saved(&mut self, saved: SavedEvents) -> Vec<Event> {
        self.agent = saved.agent;
        self.session = saved.session;
        self.model_config = saved.model_config;
        saved.events
    }

    /// Replace the agent, session and model with their committed state.
    async fn reload(&mut self) -> Result<(), AgentError> {
        let mut cursor = self.database.read().await?;
        let agent = cursor.get_agent(self.agent.id).await?;
        let session = cursor.get_session(agent.session_id).await?;
        let model_config = cursor
            .load_agent_context_state(agent.session_id, agent.id)
            .await?
            .model_config;
        cursor.close().await?;
        self.agent = agent;
        self.session = session;
        self.model_config = model_config;
        Ok(())
    }
}

/// The tools, CodeMode functions and bash functions installed for an agent,
/// kept for calls that start outside the agent loop.
#[derive(Clone)]
pub struct InstalledFunctions {
    tools: crate::tools::Tools,
    codemode_functions: crate::codemode_functions::CodeModeFunctions,
    bash_functions: crate::bash_functions::BashFunctions,
}

impl InstalledFunctions {
    pub fn new(
        tools: crate::tools::Tools,
        codemode_functions: crate::codemode_functions::CodeModeFunctions,
        bash_functions: crate::bash_functions::BashFunctions,
    ) -> Self {
        Self {
            tools,
            codemode_functions,
            bash_functions,
        }
    }

    pub fn bash_functions(&self) -> &crate::bash_functions::BashFunctions {
        &self.bash_functions
    }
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
            bash_call: None,
            function_call_id: None,
        }
    }

    /// A bash function call, from outside the agent loop. Its snapshot should
    /// save through [`SaveRoute::Runtime`].
    pub(crate) fn bash_function(
        snapshot: InvocationSnapshot,
        probe: Option<&'a ProbeHandle>,
        sessions: &'a RuntimeHandle,
        call: BashCall,
    ) -> Self {
        Self {
            state: ContextState::Invocation(snapshot),
            probe,
            sessions,
            staged: Some(StagedPrivateEvents::default()),
            bash_call: Some(std::sync::Arc::new(call)),
            function_call_id: None,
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
            bash_call: None,
            function_call_id: None,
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

    pub fn tools(&self) -> &[Box<dyn crate::tools::Tool>] {
        match &self.state {
            ContextState::Borrowed(state) => state.tools(),
            ContextState::Invocation(snapshot) => &snapshot.tools,
        }
    }

    pub fn codemode_functions(&self) -> &[Box<dyn crate::codemode_functions::CodeModeFunction>] {
        match &self.state {
            ContextState::Borrowed(state) => state.codemode_functions(),
            ContextState::Invocation(snapshot) => &snapshot.codemode_functions,
        }
    }

    /// Commands the agent's bash sessions expose, shared so sessions can keep
    /// offering them after this invocation ends.
    pub fn bash_functions(&self) -> &crate::bash_functions::BashFunctions {
        match &self.state {
            ContextState::Borrowed(state) => state.bash_functions(),
            ContextState::Invocation(snapshot) => &snapshot.bash_functions,
        }
    }

    /// Everything installed for the agent, for calls that outlive this one.
    pub fn installed_functions(&self) -> InstalledFunctions {
        let (tools, codemode_functions, bash_functions) = match &self.state {
            ContextState::Borrowed(state) => (
                state.shared_tools(),
                state.shared_codemode_functions(),
                state.bash_functions(),
            ),
            ContextState::Invocation(snapshot) => (
                &snapshot.tools,
                &snapshot.codemode_functions,
                &snapshot.bash_functions,
            ),
        };
        InstalledFunctions {
            tools: std::sync::Arc::clone(tools),
            codemode_functions: std::sync::Arc::clone(codemode_functions),
            bash_functions: std::sync::Arc::clone(bash_functions),
        }
    }

    /// Where a bash function was called from; `None` for other calls.
    pub fn bash_call(&self) -> Option<&BashCall> {
        self.bash_call.as_deref()
    }

    /// The tool call this invocation runs; `None` in hooks. A bash function
    /// gets the tool call that started its bash session.
    pub fn tool_call_id(&self) -> Option<&str> {
        match &self.state {
            ContextState::Borrowed(_) => None,
            ContextState::Invocation(snapshot) => snapshot.tool_call_id.as_deref(),
        }
    }

    /// The CodeMode or bash function call this context runs, matching the
    /// `function_call_id` of its `FunctionCall` event; `None` for tool calls
    /// and hooks.
    pub fn function_call_id(&self) -> Option<&str> {
        self.function_call_id.as_deref()
    }

    /// This context, running the function call `id`.
    pub fn with_function_call_id(mut self, id: String) -> Self {
        self.function_call_id = Some(id);
        self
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
            bash_call: self.bash_call.clone(),
            function_call_id: self.function_call_id.clone(),
        })
    }

    /// Stage a private event to save with this call, replacing one of the same
    /// kind staged earlier. A tool call saves it with its result, where the
    /// tool's own output wins over a staged event of the same kind; a bash
    /// function saves it with its `FunctionCall` event, before its output is
    /// returned. Nested invocations, such as CodeMode function calls, share
    /// their tool call's staged events.
    pub fn stage_private_event(&self, event: PrivateEvent) -> Result<(), String> {
        let staged = self
            .staged
            .as_ref()
            .ok_or("Private events can only be staged by a tool or function call")?;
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

    /// The model of the agent's current context; `None` before its first.
    pub fn model_config(&self) -> Option<&ModelConfig> {
        match &self.state {
            ContextState::Borrowed(state) => state.context().model_config(),
            ContextState::Invocation(snapshot) => snapshot.model_config.as_ref(),
        }
    }

    /// The worker's projection, which only hooks borrow.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn borrowed_projection(&self) -> Option<&crate::agent_projection::AgentProjection> {
        match &self.state {
            ContextState::Borrowed(state) => Some(state.context()),
            ContextState::Invocation(_) => None,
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
    /// An invocation's snapshot then shows the saved state. Tool responses are
    /// constructed and persisted separately by the worker. Calls from outside
    /// the agent loop cannot change the agent's status.
    pub async fn save_events(&mut self, events: &[NewEvent]) -> Result<Vec<Event>, AgentError> {
        let batch = events.iter().cloned().map(EventBatchItem::Public).collect();
        self.save_owned_event_batch(batch).await
    }

    /// Record that this call delivered the agent message `link`, linked to
    /// this tool call and, from CodeMode or bash, this function call.
    pub async fn record_delivery(
        &mut self,
        link: psa::api::events::AgentMessageLink,
    ) -> Result<(), AgentError> {
        let delivered = psa::api::events::MessageDelivered {
            link,
            tool_call_id: self.tool_call_id().map(str::to_owned),
            function_call_id: self.function_call_id.clone(),
        };
        let event = NewEvent::new(psa::api::events::EventType::MessageDelivered(delivered));
        self.save_events(&[event]).await.map(drop)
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
        let sessions = self.sessions;
        let snapshot = match &mut self.state {
            ContextState::Borrowed(state) => return state.persist_event_batch(events).await,
            ContextState::Invocation(snapshot) => snapshot,
        };
        match snapshot.saves.clone() {
            SaveRoute::Worker(saves) => save_through_worker(&saves, snapshot, events).await,
            SaveRoute::Runtime => {
                require_no_status_change(&events)?;
                let saved = sessions
                    .record_agent_events(snapshot.agent.id, events)
                    .await
                    .map_err(agent_error)?;
                snapshot.reload().await?;
                Ok(saved)
            }
        }
    }

    /// Update an invocation's agent, session and model to the agent's current
    /// state. Hooks already see the worker's state.
    pub async fn refresh(&mut self) -> Result<(), AgentError> {
        let snapshot = match &mut self.state {
            ContextState::Borrowed(_) => return Ok(()),
            ContextState::Invocation(snapshot) => snapshot,
        };
        match snapshot.saves.clone() {
            SaveRoute::Worker(saves) => {
                save_through_worker(&saves, snapshot, Vec::new()).await?;
                Ok(())
            }
            SaveRoute::Runtime => snapshot.reload().await,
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

    /// The latest private event of this kind visible to the current agent:
    /// staged by this call, or saved.
    pub async fn load_latest_private_event(
        &self,
        kind: psa_store::PrivateEventKind,
    ) -> Result<Option<psa_store::PrivateEvent>, DbError> {
        if let Some(event) = self.staged_private_event(kind) {
            return Ok(Some(event));
        }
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

/// Save through the worker's queue. An empty batch only refreshes the snapshot.
async fn save_through_worker(
    saves: &actors::UnboundedMailboxHandle<SaveRequest>,
    snapshot: &mut InvocationSnapshot,
    events: Vec<EventBatchItem>,
) -> Result<Vec<Event>, AgentError> {
    let saved = saves
        .request(|reply| SaveRequest { events, reply })
        .await
        .map_err(|_| AgentError::SupervisorUnavailable)??;
    Ok(snapshot.apply_saved(saved))
}

fn require_no_status_change(events: &[EventBatchItem]) -> Result<(), AgentError> {
    let changes_status = events.iter().any(|item| {
        matches!(item, EventBatchItem::Public(event) if matches!(event.kind, EventType::StatusChange(_)))
    });
    if changes_status {
        return Err(AgentError::InvalidEvents(
            "calls from outside the agent loop cannot change the agent's status".into(),
        ));
    }
    Ok(())
}

fn agent_error(error: RuntimeError) -> AgentError {
    match error {
        RuntimeError::Agent(error) => error,
        RuntimeError::Database(error) => AgentError::Database(error),
        _ => AgentError::SupervisorUnavailable,
    }
}
