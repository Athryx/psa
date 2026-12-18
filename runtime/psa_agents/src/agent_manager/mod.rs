//! One worker per active agent; pending requests belong to the global supervisor.

use super::{
    Agent, AgentError, AgentId,
    agent_context::AgentContext,
    agent_projection::{AgentProjection, PreparedRequest},
    publication::{Publication, log_event, status_event},
    runtime_handle::RuntimeHandle,
    supervisor::{BoundaryReply, CommandWork, LifecycleHook, SupervisorClient},
};
use crate::{
    bash_functions::BashFunctions,
    bundles::InstalledComponents,
    cancellation::wait_for_interrupt,
    codemode_functions::{CodeModeFunction, CodeModeFunctions},
    factory::{ComponentFactory, SessionComponentsHandle},
    hooks::{run_command_hooks, run_hooks},
    probes::{ProbeHandle, ProbeRegistry},
    prompts,
    tools::{self, Tools, failed_tool_result},
};
use actors::UnboundedMailbox;
use futures_util::FutureExt;
use llm_api::api::{
    self, ApiProvider, HistoryItem, HistoryItemKind, ModelResponse, ModelTurnStream, Outcome,
    RequestConfig, Usage,
};
use llm_api::providers::ModelConfig;
use psa::api::events::*;
use psa_models::ProviderRegistry;
use psa_store::NewEvent;
use psa_store::{AddEventResult, Database, EventBatchItem, Session};
use std::{collections::HashSet, sync::Arc, time::Instant};
use tokio::{sync::Mutex, task::JoinHandle};

mod retry;
#[cfg(any(test, feature = "testing"))]
#[path = "../tests/agent_manager/testing.rs"]
pub mod testing;
pub(crate) mod tool_execution;

type PersistenceResult = Result<(AddEventResult, AgentProjection), AgentError>;
type PendingPersistence = JoinHandle<PersistenceResult>;

pub use psa::api::{AgentState, MessageDelivery};
use psa::api::{CommandOutcome, CommandResult};

#[actors::mailbox(client = AgentClient, unbounded)]
pub enum AgentManagerMessage {
    /// Interrupt the agent's current inference or tool execution.
    Interrupt,
    /// Replace the worker's cached session settings.
    SessionUpdated { session: Session },
}

pub struct AgentManagerState {
    db: Database,
    agent: Agent,
    context: AgentProjection,
    session: Session,
    definition: psa::api::AgentDefinition,
    tools: Tools,
    codemode_functions: CodeModeFunctions,
    bash_functions: BashFunctions,
    components: Option<Arc<Mutex<InstalledComponents>>>,
    publication: Publication,
    pending_persistence: Option<PendingPersistence>,
    invocation_save_handle: actors::UnboundedMailboxHandle<tool_execution::SaveRequest>,
    invocation_saves: UnboundedMailbox<tool_execution::SaveRequest>,
}

impl AgentManagerState {
    pub fn database(&self) -> &Database {
        &self.db
    }

    /// Queue through which invocations and outside callers append events.
    pub(crate) fn save_handle(
        &self,
    ) -> actors::UnboundedMailboxHandle<tool_execution::SaveRequest> {
        self.invocation_save_handle.clone()
    }

    pub fn agent(&self) -> &Agent {
        &self.agent
    }

    pub fn context(&self) -> &AgentProjection {
        &self.context
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn definition(&self) -> &psa::api::AgentDefinition {
        &self.definition
    }

    pub fn tools(&self) -> &[Box<dyn tools::Tool>] {
        &self.tools
    }

    pub(crate) fn shared_tools(&self) -> &Tools {
        &self.tools
    }

    pub(crate) fn shared_codemode_functions(&self) -> &CodeModeFunctions {
        &self.codemode_functions
    }

    pub fn codemode_functions(&self) -> &[Box<dyn CodeModeFunction>] {
        &self.codemode_functions
    }

    pub fn bash_functions(&self) -> &BashFunctions {
        &self.bash_functions
    }

    /// Test seam: replace the installed tools without installing bundles.
    #[doc(hidden)]
    pub fn set_tools(&mut self, tools: Tools) {
        self.tools = tools;
    }

    /// Test seam: replace the installed codemode functions.
    #[doc(hidden)]
    pub fn set_codemode_functions(&mut self, functions: CodeModeFunctions) {
        self.codemode_functions = functions;
    }

    /// Replace the worker's cached session settings.
    #[doc(hidden)]
    pub fn update_session(&mut self, session: Session) {
        self.session = session;
    }

    pub async fn load(
        db: Database,
        publication: Publication,
        id: AgentId,
        factory: &dyn ComponentFactory,
    ) -> Result<Self, AgentError> {
        let mut state = Self::load_persisted(db, publication, id).await?;
        let components = state.install_components(factory).await?;
        state
            .attach_components(Arc::new(Mutex::new(components)))
            .await;
        Ok(state)
    }

    pub(crate) async fn install_components(
        &self,
        factory: &dyn ComponentFactory,
    ) -> Result<InstalledComponents, AgentError> {
        self.install_components_with_session(factory, None).await
    }

    pub(crate) async fn install_components_with_session(
        &self,
        factory: &dyn ComponentFactory,
        resources: Option<&SessionComponentsHandle>,
    ) -> Result<InstalledComponents, AgentError> {
        Ok(factory
            .install(&self.definition, &self.agent, &self.session, resources)
            .await?)
    }

    /// Test seam: give a loaded state installed components.
    #[doc(hidden)]
    pub async fn attach_components(&mut self, components: Arc<Mutex<InstalledComponents>>) {
        {
            let installed = components.lock().await;
            self.tools = Arc::clone(&installed.tools);
            self.codemode_functions = Arc::clone(&installed.codemode_functions);
            self.bash_functions = Arc::clone(&installed.bash_functions);
        }
        self.components = Some(components);
    }

    /// Load event state for recovery without starting agent-runtime resources.
    pub async fn load_persisted(
        db: Database,
        publication: Publication,
        id: AgentId,
    ) -> Result<Self, AgentError> {
        let mut cursor = db.read().await?;
        let agent = cursor.get_agent(id).await?;
        let session = cursor.get_session(agent.session_id).await?;
        let definition = cursor.get_agent_definition(agent.definition_id).await?;
        let context = AgentProjection::replay(&cursor.load_all_events(id).await?)?;
        cursor.close().await?;
        let (invocation_save_handle, invocation_saves) = actors::unbounded_channel();

        Ok(Self {
            db,
            publication,
            agent,
            session,
            definition,
            tools: Arc::default(),
            codemode_functions: Arc::default(),
            bash_functions: Arc::default(),
            components: None,
            context,
            pending_persistence: None,
            invocation_save_handle,
            invocation_saves,
        })
    }

    pub async fn persist_events(&mut self, events: &[NewEvent]) -> Result<Vec<Event>, AgentError> {
        self.persist_promoted_events(events, &[]).await
    }

    async fn persist_promoted_events(
        &mut self,
        events: &[NewEvent],
        promotions: &[(usize, psa::api::PendingEventId)],
    ) -> Result<Vec<Event>, AgentError> {
        let batch: Vec<_> = events.iter().cloned().map(EventBatchItem::Public).collect();
        self.persist_event_batch_with_promotions(batch, promotions)
            .await
    }

    pub async fn persist_event_batch(
        &mut self,
        events: Vec<EventBatchItem>,
    ) -> Result<Vec<Event>, AgentError> {
        self.persist_event_batch_with_promotions(events, &[]).await
    }

    async fn persist_event_batch_with_promotions(
        &mut self,
        events: Vec<EventBatchItem>,
        promotions: &[(usize, psa::api::PendingEventId)],
    ) -> Result<Vec<Event>, AgentError> {
        self.finish_persistence().await?;
        self.start_persistence(events, promotions);
        self.finish_persistence().await
    }

    /// Start an append without borrowing the worker while the commit runs.
    fn start_persistence(
        &mut self,
        events: Vec<EventBatchItem>,
        promotions: &[(usize, psa::api::PendingEventId)],
    ) {
        assert!(self.pending_persistence.is_none());
        let (events, promotions) = build_persistence_batch(events, promotions, self.agent.state);
        if events.is_empty() {
            return;
        }

        // A tool/hook may be dropped after its cancellation grace period. Track
        // the spawned append independently of the worker so supervisor recovery
        // waits for it even if the worker is aborted. During normal operation,
        // reconcile memory before subsequent work or a tool response.
        let db = self.db.clone();
        let publication = self.publication.clone();
        let agent = self.agent.id;
        let context = self.context.clone();
        let finished = publication.register_append(agent);
        self.pending_persistence = Some(tokio::spawn(async move {
            // Dropping this sender also signals completion on panic or task cancellation.
            let _finished = finished;
            publication
                .append(&db, agent, &events, &promotions, &context)
                .await
        }));
    }

    pub(crate) async fn finish_persistence(&mut self) -> Result<Vec<Event>, AgentError> {
        let Some(pending) = self.pending_persistence.as_mut() else {
            return Ok(Vec::new());
        };

        let result = pending.await;
        self.pending_persistence = None;
        let result = result.map_err(AgentError::PersistenceTask)?;
        self.apply_persistence(result)
    }

    fn apply_persistence(&mut self, result: PersistenceResult) -> Result<Vec<Event>, AgentError> {
        let (result, context) = result?;
        self.context = context;
        if let Some(state) = result.new_state {
            self.agent.state = state;
        }
        if let Some(usage) = result.new_usage {
            self.agent.usage = usage;
        }
        if let Some(cache) = result.new_cache {
            self.agent.cache = cache;
        }
        self.agent.next_event_id.0 += result.events.len() as u64;

        Ok(result.events)
    }

    async fn interrupt(&mut self) -> Result<(), AgentError> {
        if self.agent.state != AgentState::Running && self.outstanding_calls().is_empty() {
            return Ok(());
        }

        for call in self.outstanding_calls() {
            let result = failed_tool_result(call.call_id, prompts::tool_not_run());
            self.persist_events(&[NewEvent::new(EventType::ToolResult(result))])
                .await?;
        }

        if self.agent.state != AgentState::Interrupted {
            self.persist_events(&[status_event(AgentState::Interrupted)])
                .await?;
        }

        Ok(())
    }

    fn outstanding_calls(&self) -> Vec<api::ToolCall> {
        let mut calls = Vec::new();
        for item in self.context.items() {
            match &item.kind {
                HistoryItemKind::ToolCall(call) => calls.push(call.clone()),
                HistoryItemKind::ToolResult(result) => {
                    calls.retain(|call| call.call_id != result.call_id)
                }
                _ => {}
            }
        }

        calls
    }

    /// Test seam: persist a tool result as the worker would.
    #[cfg(any(test, feature = "testing"))]
    #[doc(hidden)]
    pub async fn save_tool_output(
        &mut self,
        call_id: String,
        output: tools::ToolOutput,
    ) -> Result<(), AgentError> {
        let result = ToolResult {
            delivery: None,
            call_id,
            content: output.content,
            error: output.error,
            metadata: Default::default(),
        };

        self.persist_events(&[NewEvent::new(EventType::ToolResult(result))])
            .await?;
        Ok(())
    }

    async fn infer(
        &mut self,
        providers: &ProviderRegistry,
        controls: &mut UnboundedMailbox<AgentManagerMessage>,
        invocation: &str,
    ) -> Result<(), AgentError> {
        let mut request = self.context.prepare_request(RequestConfig::default())?;
        let provider = providers
            .ensure_provider(request.history.config.model.provider)
            .await
            .map_err(|error| llm_api::Error::InvalidRequest {
                message: format!("provider credentials: {error}"),
            })?
            .ok_or_else(|| llm_api::Error::InvalidRequest {
                message: "provider is not configured".into(),
            })?;

        let started = Instant::now();
        let mut attempt_id = invocation.to_owned();
        let mut response = match providers.resolve_reasoning(&request.history.config).await {
            Err(error) => {
                build_unstreamed_response(request.history.config.clone(), Outcome::Failed(error))
            }
            Ok(reasoning) => {
                request.config.reasoning = reasoning;
                let mut attempt = 1;
                loop {
                    let response = self
                        .generate_response(&provider, &request, controls, &attempt_id)
                        .await?;
                    let Outcome::Failed(error) = &response.outcome else {
                        break response;
                    };
                    if !error.is_retryable() || attempt >= retry::MAX_INFERENCE_ATTEMPTS {
                        break response;
                    }
                    let Some(delay) = retry::retry_delay(attempt, error.retry_after()) else {
                        break response;
                    };

                    // Streamed items of the failed attempt are never committed.
                    self.publication.discard_pending(self.agent.id).await;
                    self.persist_events(&[log_event(format!(
                        "Model request failed ({error}); retrying in {:.1}s (attempt {} of {}).",
                        delay.as_secs_f64(),
                        attempt + 1,
                        retry::MAX_INFERENCE_ATTEMPTS
                    ))])
                    .await?;
                    let interrupted = self
                        .wait_saving(controls, tokio::time::sleep(delay))
                        .await?
                        .is_none();
                    if interrupted {
                        break build_unstreamed_response(
                            request.history.config.clone(),
                            Outcome::Cancelled,
                        );
                    }

                    attempt += 1;
                    attempt_id = format!("{invocation}:retry{attempt}");
                }
            }
        };
        let invocation = attempt_id.as_str();
        if let Outcome::Failed(error) = &response.outcome {
            tracing::warn!(
                agent = self.agent.id.0,
                model = %request.history.config.model.api_name,
                %error,
                "model request failed"
            );
        }
        // Some providers reuse call IDs across turns; history requires them unique.
        rename_duplicate_call_ids(self.context.items(), &mut response.items);

        let successful = matches!(
            response.outcome,
            Outcome::Completed { .. }
                | Outcome::Incomplete {
                    reason: api::StopReason::TokenLimit
                }
        );
        let id = self.agent.next_event_id.0;
        let mut events = vec![NewEvent::new(EventType::InferenceResultStart(
            InferenceResultStart {
                id,
                model_config: response.config,
                request_config: request.config,
            },
        ))];
        let mut promotions = Vec::new();
        for (index, item) in response.items.iter().enumerate() {
            promotions.push((events.len(), format!("{invocation}:{index}").into()));
            events.push(NewEvent::new(build_item_event(item)?));
        }
        events.push(NewEvent::new(EventType::InferenceResultEnd(
            InferenceResultEnd {
                id,
                outcome: response.outcome,
                usage: response.usage,
                request_time: started.elapsed(),
                response_id: response.response_id,
                provider_metadata: response.provider_metadata,
            },
        )));
        if !successful {
            events.push(status_event(AgentState::Interrupted));
        }

        self.persist_promoted_events(&events, &promotions).await?;
        self.publication.discard_pending(self.agent.id).await;
        Ok(())
    }

    /// Wait for `work` while saving queued requests from bash functions and
    /// other callers outside the agent loop, so they are not held until the
    /// next tool batch. Saves made during inference are ordered before its
    /// result, whose request did not include them. `None` means interrupted.
    async fn wait_saving<T>(
        &mut self,
        controls: &mut UnboundedMailbox<AgentManagerMessage>,
        work: impl std::future::Future<Output = T>,
    ) -> Result<Option<T>, AgentError> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                _ = wait_for_interrupt(&mut self.session, controls) => return Ok(None),
                Some(request) = self.invocation_saves.recv() => {
                    self.handle_save_request(request).await?;
                }
                output = &mut work => return Ok(Some(output)),
            }
        }
    }

    /// Wait for the session probe to reconnect. Interrupts the agent and
    /// returns `None` if it stays offline or the wait is interrupted.
    async fn wait_for_probe(
        &mut self,
        probes: &ProbeRegistry,
        controls: &mut UnboundedMailbox<AgentManagerMessage>,
    ) -> Result<Option<ProbeHandle>, AgentError> {
        let timeout = retry::PROBE_RECONNECT_TIMEOUT;
        self.persist_events(&[log_event(format!(
            "Session probe is disconnected; waiting up to {}s for it to reconnect.",
            timeout.as_secs()
        ))])
        .await?;

        // The session's probe may change while waiting, so re-read it on each update.
        let waited = tokio::time::timeout(timeout, async {
            loop {
                let probe_id = self.session.probe_id;
                tokio::select! {
                    biased;
                    message = controls.recv() => match message {
                        Some(AgentManagerMessage::SessionUpdated { session }) => self.session = session,
                        Some(AgentManagerMessage::Interrupt) | None => return Ok(None),
                    },
                    Some(request) = self.invocation_saves.recv() => {
                        self.handle_save_request(request).await?;
                    }
                    probe = probes.wait_for_handle(probe_id) => return Ok::<_, AgentError>(probe.ok()),
                }
            }
        })
        .await;
        let reconnected = match waited {
            Ok(waited) => Ok(waited?),
            Err(elapsed) => Err(elapsed),
        };

        match reconnected {
            Ok(Some(probe)) => {
                self.persist_events(&[log_event("Session probe reconnected.".into())])
                    .await?;
                Ok(Some(probe))
            }
            Ok(None) => {
                self.interrupt().await?;
                Ok(None)
            }
            Err(_) => {
                self.persist_events(&[NewEvent::new(EventType::StatusChange(StatusChange {
                    new_status: AgentState::Interrupted,
                    reason: Some("session probe is disconnected".into()),
                }))])
                .await?;
                self.interrupt().await?;
                Ok(None)
            }
        }
    }

    /// Send one model request and stream its response, stopping on interrupt.
    async fn generate_response(
        &mut self,
        provider: &impl ApiProvider,
        request: &PreparedRequest,
        controls: &mut UnboundedMailbox<AgentManagerMessage>,
        invocation: &str,
    ) -> Result<ModelResponse, AgentError> {
        let generated = self
            .wait_saving(
                controls,
                provider.generate(&request.history, &request.config),
            )
            .await?;
        let response = match generated {
            Some(Ok(stream)) => self.collect_response(stream, controls, invocation).await?,
            Some(Err(error)) => {
                build_unstreamed_response(request.history.config.clone(), Outcome::Failed(error))
            }
            // The request may already have reached the provider: usage unknown.
            None => {
                let mut response = ModelResponse::new(request.history.config.clone());
                response.outcome = Outcome::Cancelled;
                response
            }
        };

        Ok(response)
    }

    async fn collect_response(
        &mut self,
        mut stream: impl ModelTurnStream,
        controls: &mut UnboundedMailbox<AgentManagerMessage>,
        invocation: &str,
    ) -> Result<ModelResponse, AgentError> {
        loop {
            let Some(event) = self.wait_saving(controls, stream.next_event()).await? else {
                stream.close();
                break;
            };
            let Some(Ok(event)) = event else {
                break;
            };

            let index = match event {
                api::TurnEvent::ItemAdded { index }
                | api::TurnEvent::ItemUpdated { index, .. }
                | api::TurnEvent::ItemCompleted { index } => index,
                _ => continue,
            };
            let Some(item) = stream.current().items.get(index) else {
                continue;
            };

            self.publication
                .upsert(
                    self.agent.session_id,
                    self.agent.id,
                    format!("{invocation}:{index}").into(),
                    build_item_event(item)?,
                )
                .await;
        }

        Ok(stream.into_output())
    }
}

/// Repair an incomplete event stream and return the repaired state.
pub(crate) async fn recover_agent(
    db: &Database,
    publication: &Publication,
    id: AgentId,
) -> Result<AgentManagerState, AgentError> {
    let mut state = AgentManagerState::load_persisted(db.clone(), publication.clone(), id).await?;
    let events = build_recovery_events(&state.agent, &state.context)?;
    if !events.is_empty() {
        state.persist_events(&events).await?;
    }

    Ok(state)
}

/// Give each tool call in `items` an ID not already used by `history` or an
/// earlier call in `items`, by appending `~N`. Runs before the calls persist,
/// so their results are recorded under the new IDs.
fn rename_duplicate_call_ids(history: &[HistoryItem], items: &mut [HistoryItem]) {
    let mut used: HashSet<String> = history
        .iter()
        .filter_map(|item| match &item.kind {
            HistoryItemKind::ToolCall(call) => Some(call.call_id.clone()),
            _ => None,
        })
        .collect();

    for item in items {
        let HistoryItemKind::ToolCall(call) = &mut item.kind else {
            continue;
        };
        if used.insert(call.call_id.clone()) {
            continue;
        }
        let renamed = (2..)
            .map(|suffix| format!("{}~{suffix}", call.call_id))
            .find(|candidate| !used.contains(candidate))
            .expect("unbounded suffixes");
        tracing::warn!(original = %call.call_id, %renamed, "renamed duplicate tool call ID");
        used.insert(renamed.clone());
        call.call_id = renamed;
    }
}

pub(crate) fn build_recovery_events(
    agent: &Agent,
    context: &AgentProjection,
) -> Result<Vec<NewEvent>, AgentError> {
    let mut events = Vec::new();
    let mut context = context.clone();
    if let Some(start) = context.open_inference_result() {
        events.push(NewEvent::new(EventType::InferenceResultEnd(
            InferenceResultEnd {
                id: start.id,
                outcome: Outcome::Cancelled,
                usage: Default::default(),
                request_time: Default::default(),
                response_id: None,
                provider_metadata: Default::default(),
            },
        )));
        context.apply_event(&Event {
            id: agent.next_event_id,
            source_agent_id: agent.id,
            timestamp: events[0].timestamp,
            kind: events[0].kind.clone(),
        })?;
    }
    let completed_result = agent.state == AgentState::Idle && context.has_completed_result();
    let resolved: HashSet<&str> = context
        .items()
        .iter()
        .filter_map(|item| match &item.kind {
            HistoryItemKind::ToolResult(result) => Some(result.call_id.as_str()),
            _ => None,
        })
        .collect();
    for item in context.items() {
        let HistoryItemKind::ToolCall(call) = &item.kind else {
            continue;
        };
        if resolved.contains(call.call_id.as_str()) {
            continue;
        }

        let result = if completed_result
            && context.result_producer_call_id() == Some(call.call_id.as_str())
        {
            // Result is the durable effect. A crash/fork can omit its later tool
            // acknowledgement; repair the first unresolved sequential producer,
            // not the artifact or any later calls that never ran.
            ToolResult {
                delivery: None,
                call_id: call.call_id.clone(),
                content: prompts::result_recorded(),
                error: false,
                metadata: Default::default(),
            }
        } else {
            failed_tool_result(
                call.call_id.clone(),
                if completed_result {
                    prompts::tool_not_run()
                } else {
                    prompts::tool_interrupted()
                },
            )
        };
        events.push(NewEvent::new(EventType::ToolResult(result)));
    }

    if !completed_result && (!events.is_empty() || agent.state == AgentState::Running) {
        events.push(status_event(AgentState::Interrupted));
    }

    Ok(events)
}

/// A response to a request that ended before a response stream opened: refused
/// locally, unsent, or rejected with an error status. Nothing was generated, so
/// it reports zero usage rather than leaving it unknown.
fn build_unstreamed_response(config: ModelConfig, outcome: Outcome) -> ModelResponse {
    let mut response = ModelResponse::new(config);
    response.outcome = outcome;
    response.usage = Usage::zero();
    response
}

fn build_item_event(item: &HistoryItem) -> Result<EventType, AgentError> {
    Ok(match &item.kind {
        HistoryItemKind::Message(message) => EventType::Message(Message {
            source: None,
            description: None,
            message_type: MessageType::Agent,
            content: message.content.clone(),
            metadata: item.metadata.clone(),
        }),
        HistoryItemKind::Reasoning(reasoning) => EventType::Thinking(Thinking {
            contents: reasoning.clone(),
            metadata: item.metadata.clone(),
        }),
        HistoryItemKind::ToolCall(call) => EventType::ToolCall(ToolCall {
            call_id: call.call_id.clone(),
            tool_name: call.name.clone(),
            arguments: call.arguments.clone(),
            metadata: item.metadata.clone(),
        }),
        HistoryItemKind::ProviderItem(_) => EventType::ProviderItem(item.clone()),
        HistoryItemKind::ToolResult(_) => {
            return Err(llm_api::Error::Protocol {
                message: "provider returned a client tool result".into(),
            }
            .into());
        }
    })
}

/// Filter redundant statuses without detaching private events from their public anchor.
/// Promotion offsets count public events, not batch items.
fn build_persistence_batch(
    events: Vec<EventBatchItem>,
    promotions: &[(usize, psa::api::PendingEventId)],
    mut status: AgentState,
) -> (Vec<EventBatchItem>, Vec<(usize, psa::api::PendingEventId)>) {
    let mut filtered = Vec::new();
    let mut filtered_promotions = Vec::new();
    let mut public_index = 0;
    let mut filtered_public_count = 0;
    let mut events = events.into_iter().peekable();
    while let Some(item) = events.next() {
        let EventBatchItem::Public(event) = &item else {
            // Leading private items remain invalid rather than being silently dropped.
            filtered.push(item);
            continue;
        };
        let has_private = matches!(events.peek(), Some(EventBatchItem::Private(_)));
        let redundant = if let EventType::StatusChange(change) = &event.kind {
            let redundant = change.new_status == status;
            status = change.new_status;
            redundant
        } else {
            false
        };
        if !redundant || has_private {
            for (_, id) in promotions
                .iter()
                .filter(|(offset, _)| *offset == public_index)
            {
                filtered_promotions.push((filtered_public_count, id.clone()));
            }
            filtered.push(item);
            filtered_public_count += 1;
        }
        public_index += 1;
    }

    (filtered, filtered_promotions)
}

fn drain_controls(
    state: &mut AgentManagerState,
    controls: &mut UnboundedMailbox<AgentManagerMessage>,
) -> bool {
    let mut interrupted = false;
    while let Ok(message) = controls.try_recv() {
        match message {
            AgentManagerMessage::Interrupt => interrupted = true,
            AgentManagerMessage::SessionUpdated { session } => state.session = session,
        }
    }
    interrupted || controls.is_closed()
}

pub(crate) async fn run_worker(
    mut state: AgentManagerState,
    generation: u64,
    manager: SupervisorClient,
    mut controls: UnboundedMailbox<AgentManagerMessage>,
    providers: ProviderRegistry,
    probes: ProbeRegistry,
    sessions: RuntimeHandle,
) -> Result<(), AgentError> {
    let shared = Arc::clone(
        state
            .components
            .as_ref()
            .expect("worker components attached"),
    );
    let mut components = shared.lock().await;
    let hooks = &mut components.hooks;
    // A panic unwinds straight to the supervisor, which drains registered
    // commits before recovering the agent.
    let outcome: Result<(), AgentError> = async {
        let mut invocation = 0u64;

        loop {
            if drain_controls(&mut state, &mut controls) {
                state.interrupt().await?;
            }

            match manager
                .boundary(state.agent.id, generation, state.agent.state)
                .await
                .map_err(|_| AgentError::SupervisorUnavailable)?
            {
                BoundaryReply::Stop => return Ok(()),
                BoundaryReply::Hook(invocation) => {
                    let hook = match invocation {
                        LifecycleHook::AgentCreate => &mut hooks.agent_create,
                        LifecycleHook::SessionUpdate(session) => {
                            state.update_session(session);
                            &mut hooks.session_update
                        }
                    };
                    let probe = probes.handle(state.session.probe_id).await.ok();
                    if run_hooks(
                        hook,
                        &mut AgentContext::with_optional_probe(
                            &mut state,
                            probe.as_ref(),
                            &sessions,
                        ),
                        &mut controls,
                    )
                    .await?
                    {
                        state.interrupt().await?;
                    }
                    continue;
                }
                BoundaryReply::Work(request) => {
                    state
                        .persist_events(&[
                            NewEvent::new(EventType::Message(Message {
                                source: request.source,
                                description: request.description,
                                message_type: request.message_type,
                                content: request.content,
                                metadata: Default::default(),
                            })),
                            status_event(AgentState::Running),
                        ])
                        .await?;
                    manager
                        .consumed(state.agent.id, generation, request.id)
                        .await
                        .map_err(|_| AgentError::SupervisorUnavailable)?;
                    continue;
                }
                BoundaryReply::Command(request) => {
                    let (record, reply, interrupted) = match request.work {
                        CommandWork::Record(record) => (record, None, false),
                        CommandWork::Run { command, reply } => {
                            let probe = probes.handle(state.session.probe_id).await.ok();
                            let mut context = AgentContext::with_optional_probe(
                                &mut state,
                                probe.as_ref(),
                                &sessions,
                            );
                            let (handled, interrupted) = run_command_hooks(
                                &mut hooks.command,
                                &mut context,
                                &mut controls,
                                &command,
                            )
                            .await?;
                            let result = match handled {
                                Some(result) => result,
                                None if interrupted => CommandResult {
                                    outcome: CommandOutcome::Interrupted,
                                    output: None,
                                },
                                None => CommandResult {
                                    outcome: CommandOutcome::Failed,
                                    output: Some("No installed hook handled this command.".into()),
                                },
                            };
                            (
                                CommandRecord::new(&command, result),
                                Some(reply),
                                interrupted,
                            )
                        }
                    };

                    // Recorded after execution, so the record carries its outcome
                    // and follows the events the command produced.
                    state
                        .persist_events(&[NewEvent::new(EventType::Command(record.clone()))])
                        .await?;
                    if let Some(reply) = reply {
                        let _ = reply.send(CommandResult {
                            outcome: record.outcome,
                            output: record.output,
                        });
                    }
                    if interrupted {
                        state.interrupt().await?;
                    }
                    // Consumed only after execution, so a failed worker reports it.
                    manager
                        .consumed(state.agent.id, generation, request.id)
                        .await
                        .map_err(|_| AgentError::SupervisorUnavailable)?;
                    continue;
                }
                BoundaryReply::Continue => {}
            }

            if state.agent.state != AgentState::Running {
                continue;
            }
            if drain_controls(&mut state, &mut controls) {
                state.interrupt().await?;
                continue;
            }

            let probe = match probes.handle(state.session.probe_id).await {
                Ok(probe) => probe,
                Err(_) => match state.wait_for_probe(&probes, &mut controls).await? {
                    Some(probe) => probe,
                    None => continue,
                },
            };

            if run_hooks(
                &mut hooks.before_request,
                &mut AgentContext::new(&mut state, &probe, &sessions),
                &mut controls,
            )
            .await?
            {
                state.interrupt().await?;
                continue;
            }

            if state.agent.state != AgentState::Running {
                state.interrupt().await?;
                continue;
            }

            invocation += 1;
            let invocation_id = format!(
                "{}:{generation}:{invocation}:{}",
                state.agent.id.0,
                time::OffsetDateTime::now_utc().unix_timestamp_nanos()
            );
            state
                .infer(&providers, &mut controls, &invocation_id)
                .await?;

            if run_hooks(
                &mut hooks.after_request,
                &mut AgentContext::new(&mut state, &probe, &sessions),
                &mut controls,
            )
            .await?
            {
                state.interrupt().await?;
                continue;
            }

            state
                .resolve_tools(&probe, &sessions, &mut controls)
                .await?;
        }
    }
    .await;

    // Retain hooks and owners for the next worker generation. Only runtime
    // shutdown cleans resources; retirement and recovery release the borrow.
    drop(components);

    // Finish saves still in flight before handing the agent back.
    let persistence = async {
        state.finish_persistence().await?;
        state.drain_invocation_saves().await
    }
    .await;
    if let Err(error) = &persistence {
        tracing::error!(agent = state.agent.id.0, %error, "worker persistence cleanup failed");
    }
    outcome?;
    persistence?;
    Ok(())
}

#[cfg(test)]
#[path = "../tests/agent_manager/bundle_tests.rs"]
mod bundle_tests;
#[cfg(test)]
#[path = "../tests/agent_manager/result_recovery_tests.rs"]
mod result_recovery_tests;
#[cfg(test)]
#[path = "../tests/agent_manager/tests.rs"]
mod tests;
