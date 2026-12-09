//! The Review completion policy: when the agent replies without tool calls, a
//! hidden reviewer agent with read-only file tools decides whether it is done.
use super::{Hook, HookError, stop_without_tools::build_text_completion_events};
use llm_api::api::{ContentBlock, Outcome, StopReason};
use psa::api::{
    AgentDefinitionId, AgentEffort, AgentModel, AgentResult, BundleConfig, EffortSelection,
    ModelSelection,
    events::{Event, EventId, EventType, Log, Message, MessageType, StatusChange},
};
use psa_agents::{
    AgentState, NewAgent, agent_context::AgentContext, cancellation::Cancellation,
    supervisor::RuntimeError,
};
use psa_store::{CreateAgentDefinition, NewEvent};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::Mutex;

const MARKER_NAMESPACE: &str = "psa.review";
const MARKER_VERSION: u32 = 1;
/// Budget for the request and reply text given to the reviewer, each.
const MAX_REVIEW_INPUT_BYTES: usize = 30_000;
const REVIEWER_RESULT_RETRIES: u32 = 3;

const REVIEWER_SYSTEM_PROMPT: &str = "You are a reviewer agent. Another agent, working in this same directory, has stopped and claims it is finished. Your first message gives the request it was working on and its final reply.

Decide independently whether the request has actually been completed correctly. Do not trust the agent's claims: inspect the files yourself with your read-only tools (read, ls, grep, find). You cannot modify anything, and you must not try to finish the work yourself.

Approve only when the work fully satisfies the request. Otherwise reject it, with specific, actionable feedback: what is missing or wrong, where, and how you checked. The agent receives your feedback and continues working, so write it to the agent.

When you have decided, call record_result with your verdict and feedback.";

/// The reviewer's recorded result, enforced through its TypedResult bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewVerdict {
    /// `approved` when the request is fully and correctly completed; otherwise `rejected`.
    verdict: Verdict,
    /// For a rejection, what is missing or wrong and how you checked, written to the
    /// agent. For an approval, a short summary of what you verified.
    feedback: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Approved,
    Rejected,
}

/// Configuration shared by every installation of one Review bundle.
pub(crate) struct ReviewSettings {
    pub model: ModelSelection,
    pub prompt: Option<String>,
    pub max_rejections: u32,
}

/// Reviewer bookkeeping: one definition per resolved model, and the counter
/// that keeps reviewer agent names unique within the session.
#[derive(Default)]
struct Reviewers {
    counter: Option<u64>,
    definition: Option<(AgentModel, AgentDefinitionId)>,
}

#[derive(Clone)]
pub struct ReviewHook {
    settings: Arc<ReviewSettings>,
    reviewers: Arc<Mutex<Reviewers>>,
}

impl ReviewHook {
    pub(crate) fn new(settings: ReviewSettings) -> Self {
        Self {
            settings: Arc::new(settings),
            reviewers: Arc::default(),
        }
    }

    async fn after_request(
        &self,
        context: &mut AgentContext<'_>,
        cancellation: &mut Cancellation,
    ) -> Result<(), HookError> {
        if cancellation.is_cancelled() || context.agent().state != AgentState::Running {
            return Ok(());
        }
        let Some(response) = context.load_last_inference_result().await? else {
            return Ok(());
        };
        let EventType::InferenceResultEnd(end) = &response.end.kind else {
            return Ok(());
        };
        let has_tools = response
            .items
            .iter()
            .any(|event| matches!(event.kind, EventType::ToolCall(_)));
        if has_tools || !can_settle(&end.outcome) {
            return Ok(());
        }

        let events = context.load_all_events().await?;
        let run = RunHistory::replay(&events);
        let Some(run_start) = run.run_start else {
            return Ok(());
        };
        // A restarted worker must not review the same reply twice.
        if response.start.id <= run_start || run.reviewed.contains(&response.start.id) {
            return Ok(());
        }

        let completion = build_text_completion_events(&response.items);
        let EventType::Result(AgentResult::Text(reply)) = &completion[0].kind else {
            unreachable!("text completion starts with its text result");
        };
        let request = collect_request(&events);
        let input = build_review_message(&request, reply, &run.feedback);

        let review = self.review(context, input, cancellation).await;
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let marker = |verdict: Option<&ReviewVerdict>| ReviewMarker {
            namespace: MARKER_NAMESPACE.into(),
            version: MARKER_VERSION,
            run_start,
            inference_start: response.start.id,
            verdict: verdict.map(|verdict| verdict.verdict),
            feedback: verdict.map(|verdict| verdict.feedback.clone()),
        };

        let updates = match review {
            Ok(verdict) if verdict.verdict == Verdict::Approved => {
                let mut updates = vec![marker(Some(&verdict)).into_event(false)];
                updates.extend(completion);
                updates
            }
            Ok(verdict) if run.rejections >= u64::from(self.settings.max_rejections) => vec![
                marker(Some(&verdict)).into_event(true),
                NewEvent::new(EventType::StatusChange(StatusChange {
                    new_status: AgentState::Interrupted,
                    reason: Some(format!(
                        "The reviewer rejected the work {} times. Last feedback: {}",
                        run.rejections + 1,
                        verdict.feedback.trim()
                    )),
                })),
            ],
            Ok(verdict) => vec![
                marker(Some(&verdict)).into_event(false),
                NewEvent::new(EventType::Message(Message::harness(
                    format!(
                        "A reviewer checked your work and did not accept it yet. Reviewer feedback:\n\n{}\n\nAddress the feedback, then reply without tool calls when you are done; your work will be reviewed again.",
                        verdict.feedback.trim()
                    ),
                    "Review rejected",
                ))),
            ],
            Err(error @ (HookError::Database(_) | HookError::Agent(_))) => return Err(error),
            Err(error) => vec![
                marker(None).into_event(true),
                NewEvent::new(EventType::StatusChange(StatusChange {
                    new_status: AgentState::Interrupted,
                    reason: Some(format!("The review could not be completed: {error}")),
                })),
            ],
        };
        context.save_events(&updates).await?;
        Ok(())
    }

    /// Run one hidden reviewer agent to completion and read its verdict. The
    /// reviewer is interrupted on every failure, including cancellation.
    async fn review(
        &self,
        context: &AgentContext<'_>,
        input: String,
        cancellation: &mut Cancellation,
    ) -> Result<ReviewVerdict, HookError> {
        let sessions = context.runtime();
        let session = context.session().id;
        let model = resolve_model(&self.settings.model, &context.definition().model);

        let mut reviewers = self.reviewers.lock().await;
        let definition_id = match &reviewers.definition {
            Some((configured, id)) if *configured == model => *id,
            _ => {
                let definition = sessions
                    .create_agent_definition(build_reviewer_definition(
                        model.clone(),
                        self.settings.prompt.as_deref(),
                    ))
                    .await?;
                reviewers.definition = Some((model, definition.id));
                definition.id
            }
        };
        let prefix = format!("_internal_{}_review", context.agent().name);
        if reviewers.counter.is_none() {
            reviewers.counter = Some(
                sessions
                    .list_agents(session)
                    .await?
                    .iter()
                    .filter_map(|agent| agent.name.strip_prefix(&prefix)?.parse::<u64>().ok())
                    .max()
                    .unwrap_or(0),
            );
        }
        let count = reviewers.counter.unwrap_or(0).saturating_add(1);
        reviewers.counter = Some(count);
        drop(reviewers);

        if cancellation.is_cancelled() {
            return Err(RuntimeError::Cancelled.into());
        }
        let agent = sessions
            .create_agent_with_model(
                session,
                NewAgent {
                    definition_id,
                    name: format!("{prefix}{count}"),
                    subagent_parent_id: None,
                    interactive: false,
                    hidden: true,
                },
                None,
            )
            .await?;

        // Await submission even on cancellation, then stop that exact agent:
        // dropping a queued submission would not retract it.
        let result = async {
            if cancellation.is_cancelled() {
                return Err(RuntimeError::Cancelled.into());
            }
            sessions
                .steer(session, agent.id, crate::prompts::text(input))
                .await?;
            let result = sessions
                .await_result(session, agent.id, None, cancellation)
                .await?;
            parse_verdict(result.value)
        }
        .await;
        if result.is_err() {
            sessions.interrupt(session, agent.id).await?;
        }
        result
    }
}

fn can_settle(outcome: &Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Completed { .. }
            | Outcome::Incomplete {
                reason: StopReason::TokenLimit
            }
    )
}

/// The reviewer's model policy, resolving `Parent` against the reviewed agent's.
fn resolve_model(selection: &ModelSelection, parent: &AgentModel) -> AgentModel {
    match selection {
        ModelSelection::Global => AgentModel::Global,
        ModelSelection::Parent => parent.clone(),
        ModelSelection::Fixed { model, effort } => AgentModel::Fixed {
            model: model.clone(),
            effort: match effort {
                EffortSelection::Fixed(effort) => AgentEffort::Fixed(*effort),
                EffortSelection::Parent => parent.effort(),
                EffortSelection::Global => AgentEffort::Global,
            },
        },
    }
}

fn build_reviewer_definition(model: AgentModel, prompt: Option<&str>) -> CreateAgentDefinition {
    let prompt = match prompt.map(str::trim).filter(|prompt| !prompt.is_empty()) {
        Some(extra) => {
            format!("{REVIEWER_SYSTEM_PROMPT}\n\nAdditional review instructions:\n{extra}")
        }
        None => REVIEWER_SYSTEM_PROMPT.into(),
    };
    CreateAgentDefinition {
        name: "_internal_review".into(),
        model,
        bundles: vec![
            BundleConfig::Startup {
                base_prompt: false,
                project_context: true,
                cwd: true,
                skills: false,
            },
            BundleConfig::ExtraSystemPrompt { prompt },
            BundleConfig::FileTools {
                read_only: true,
                search: true,
            },
            BundleConfig::typed_result_with_retries::<ReviewVerdict>(REVIEWER_RESULT_RETRIES),
        ],
        ..Default::default()
    }
}

fn parse_verdict(result: AgentResult) -> Result<ReviewVerdict, HookError> {
    let AgentResult::Json(value) = result else {
        return Err(RuntimeError::Invalid("the reviewer did not record a verdict".into()).into());
    };
    serde_json::from_value(value).map_err(|error| {
        RuntimeError::Invalid(format!("the reviewer recorded an invalid verdict: {error}")).into()
    })
}

/// Text of the messages that make up the agent's current request: human and
/// agent-to-agent messages since its last completed result.
fn collect_request(events: &[Event]) -> String {
    let since = events
        .iter()
        .rposition(|event| matches!(event.kind, EventType::Result(_)))
        .map_or(0, |index| index + 1);
    let messages: Vec<String> = events[since..]
        .iter()
        .filter_map(|event| match &event.kind {
            EventType::Message(message)
                if matches!(
                    message.message_type,
                    MessageType::Human | MessageType::Subagent
                ) =>
            {
                Some(extract_text(&message.content))
            }
            _ => None,
        })
        .filter(|text| !text.trim().is_empty())
        .collect();
    messages.join("\n\n")
}

fn extract_text(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_review_message(request: &str, reply: &str, earlier_feedback: &[String]) -> String {
    let request = if request.trim().is_empty() {
        "(no request text was found)"
    } else {
        request
    };
    let reply = if reply.trim().is_empty() {
        "(the agent's final reply was empty)"
    } else {
        reply
    };
    let mut message = format!(
        "Review whether the agent has finished the request below.\n\n<request>\n{}\n</request>\n\n<final_reply>\n{}\n</final_reply>",
        crate::prompts::truncate_middle(request, MAX_REVIEW_INPUT_BYTES),
        crate::prompts::truncate_middle(reply, MAX_REVIEW_INPUT_BYTES),
    );
    if !earlier_feedback.is_empty() {
        let feedback = earlier_feedback
            .iter()
            .enumerate()
            .map(|(index, feedback)| format!("{}. {}", index + 1, feedback.trim()))
            .collect::<Vec<_>>()
            .join("\n");
        message.push_str(&format!(
            "\n\nEarlier reviews in this run rejected the work with this feedback; check whether it has been addressed:\n<earlier_feedback>\n{}\n</earlier_feedback>",
            crate::prompts::truncate_middle(&feedback, MAX_REVIEW_INPUT_BYTES)
        ));
    }
    message
}

/// One review, saved as a namespaced diagnostic log excluded from model history.
#[derive(Debug, Serialize, Deserialize)]
struct ReviewMarker {
    namespace: String,
    version: u32,
    run_start: EventId,
    inference_start: EventId,
    /// `None` when the review itself failed.
    verdict: Option<Verdict>,
    feedback: Option<String>,
}

impl ReviewMarker {
    fn into_event(self, error: bool) -> NewEvent {
        NewEvent::new(EventType::Log(Log {
            error,
            message: serde_json::to_string(&self).expect("review marker is serializable"),
        }))
    }
}

/// The current run, replayed from the agent's events.
#[derive(Debug, Default)]
struct RunHistory {
    run_start: Option<EventId>,
    /// Replies already reviewed in this run, by inference start.
    reviewed: Vec<EventId>,
    rejections: u64,
    feedback: Vec<String>,
}

impl RunHistory {
    fn replay(events: &[Event]) -> Self {
        let mut history = Self::default();
        let mut status = AgentState::Idle;
        for event in events {
            match &event.kind {
                EventType::StatusChange(change) => {
                    if change.new_status == AgentState::Running && status != AgentState::Running {
                        history = Self {
                            run_start: Some(event.id),
                            ..Self::default()
                        };
                    }
                    status = change.new_status;
                }
                // A result ends its run, even at a fork cut before its Idle event.
                EventType::Result(_) => status = AgentState::Idle,
                EventType::Log(log) => {
                    let Ok(marker) = serde_json::from_str::<ReviewMarker>(&log.message) else {
                        continue;
                    };
                    if marker.namespace != MARKER_NAMESPACE
                        || marker.version != MARKER_VERSION
                        || history.run_start != Some(marker.run_start)
                    {
                        continue;
                    }
                    history.reviewed.push(marker.inference_start);
                    if marker.verdict == Some(Verdict::Rejected) {
                        history.rejections += 1;
                        history.feedback.extend(marker.feedback);
                    }
                }
                _ => {}
            }
        }
        history
    }
}

impl Hook for ReviewHook {
    fn name(&self) -> &'static str {
        "Review"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }

    async fn run(
        &mut self,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<(), HookError> {
        match self.after_request(context, &mut cancellation).await {
            Err(HookError::Runtime(RuntimeError::Cancelled)) if cancellation.is_cancelled() => {
                Ok(())
            }
            result => result,
        }
    }
}

#[cfg(test)]
#[path = "../tests/hooks/review/tests.rs"]
mod tests;
