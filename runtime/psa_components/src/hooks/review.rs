//! The Review completion policy: goal mode in which a hidden reviewer agent with
//! read-only file tools decides whether a running goal is complete, each time
//! the agent replies without tool calls.
use super::{Hook, HookError, stop_without_tools::build_text_completion_events};
use crate::bundles::goal::{GoalHandle, GoalOperation, GoalStatus, load_goal_state};
use llm_api::api::{Outcome, StopReason};
use psa::api::{
    AgentDefinitionId, AgentEffort, AgentModel, AgentResult, BundleConfig, EffortSelection,
    ModelSelection,
    events::{Event, EventId, EventType, Log, Message},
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
/// Budget for the goal and reply text given to the reviewer, each.
const MAX_REVIEW_INPUT_BYTES: usize = 30_000;
const REVIEWER_RESULT_RETRIES: u32 = 3;

const REVIEWER_SYSTEM_PROMPT: &str = "You are a reviewer agent. Another agent, working in this same directory, has stopped and claims it is finished. Your first message gives the goal it was working on and its final reply.

Decide independently whether the goal has actually been completed correctly. Do not trust the agent's claims: inspect the files yourself with your read-only tools (read, ls, grep, find). You cannot modify anything, and you must not try to finish the work yourself.

Approve only when the work fully achieves the goal. Otherwise reject it, with specific, actionable feedback: what is missing or wrong, where, and how you checked. The agent receives your feedback and continues working, so write it to the agent.

When you have decided, call record_result with your verdict and feedback.";

/// The reviewer's recorded result, enforced through its TypedResult bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewVerdict {
    /// `approved` when the goal is fully and correctly completed; otherwise `rejected`.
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

/// Reviews final replies while a goal is running; the Review bundle also
/// installs the `/goal` command handler over the same goal state.
#[derive(Clone)]
pub struct ReviewHook {
    settings: Arc<ReviewSettings>,
    goals: GoalHandle,
    reviewers: Arc<Mutex<Reviewers>>,
}

impl ReviewHook {
    pub(crate) fn new(settings: ReviewSettings, goals: GoalHandle) -> Self {
        Self {
            settings: Arc::new(settings),
            goals,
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

        // Without a running goal, a final reply settles the run as usual.
        let completion = build_text_completion_events(&response.items);
        let state = load_goal_state(context).await?;
        let Some(goal) = state.goal.clone().filter(|_| state.is_running()) else {
            context.save_events(&completion).await?;
            return Ok(());
        };

        // A restarted worker must not review the same reply twice.
        let history = ReviewHistory::replay(&context.load_all_events().await?, state.generation);
        if history.reviewed.contains(&response.start.id) {
            return Ok(());
        }
        let EventType::Result(AgentResult::Text(reply)) = &completion[0].kind else {
            unreachable!("text completion starts with its text result");
        };
        let input = build_review_message(&goal, reply, &history.feedback);

        let review = self.review(context, input, cancellation).await;
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let marker = |verdict: Option<&ReviewVerdict>| ReviewMarker {
            namespace: MARKER_NAMESPACE.into(),
            version: MARKER_VERSION,
            generation: state.generation,
            inference_start: response.start.id,
            verdict: verdict.map(|verdict| verdict.verdict),
            feedback: verdict.map(|verdict| verdict.feedback.clone()),
        };

        let (status, reason, marker) = match review {
            Ok(verdict) if verdict.verdict == Verdict::Approved => {
                let reason = Some(verdict.feedback.trim())
                    .filter(|feedback| !feedback.is_empty())
                    .unwrap_or("Approved by the reviewer.")
                    .to_owned();
                (
                    GoalStatus::Completed,
                    reason,
                    marker(Some(&verdict)).into_event(false),
                )
            }
            Ok(verdict) if history.rejections >= u64::from(self.settings.max_rejections) => {
                let count = history.rejections + 1;
                let reason = format!(
                    "The reviewer rejected the work {count} {}. Last feedback: {}",
                    if count == 1 { "time" } else { "times" },
                    verdict.feedback.trim()
                );
                (
                    GoalStatus::Blocked,
                    reason,
                    marker(Some(&verdict)).into_event(true),
                )
            }
            Ok(verdict) => {
                let note = Message::harness(
                    format!(
                        "A reviewer checked your work and did not accept it yet. Reviewer feedback:\n\n{}\n\nAddress the feedback, then reply without tool calls when you are done; your work will be reviewed again.",
                        verdict.feedback.trim()
                    ),
                    "Review rejected",
                );
                context
                    .save_events(&[
                        marker(Some(&verdict)).into_event(false),
                        NewEvent::new(EventType::Message(note)),
                    ])
                    .await?;
                return Ok(());
            }
            Err(error @ (HookError::Database(_) | HookError::Agent(_))) => return Err(error),
            Err(error) => (
                GoalStatus::Blocked,
                format!("The review could not be completed: {error}"),
                marker(None).into_event(true),
            ),
        };

        // Completing or blocking the goal settles this run with the reply, as in
        // goal mode; a blocked goal stays paused until the user resumes it.
        let blocked_note = (status == GoalStatus::Blocked).then(|| {
            NewEvent::new(EventType::Message(Message::harness(
                format!("The goal is blocked and paused until the user resumes it. {reason}"),
                "Goal blocked",
            )))
        });
        let operation = GoalOperation::Status {
            status,
            reason: Some(reason),
        };
        self.goals
            .execute_with(operation, context, cancellation, |_, _| {
                let mut events = vec![marker];
                events.extend(blocked_note);
                events.extend(completion);
                events
            })
            .await
            .map_err(RuntimeError::Invalid)?;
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

fn build_review_message(goal: &str, reply: &str, earlier_feedback: &[String]) -> String {
    let reply = if reply.trim().is_empty() {
        "(the agent's final reply was empty)"
    } else {
        reply
    };
    let mut message = format!(
        "Review whether the agent has completed the goal below.\n\n<goal>\n{}\n</goal>\n\n<final_reply>\n{}\n</final_reply>",
        crate::prompts::truncate_middle(goal, MAX_REVIEW_INPUT_BYTES),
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
            "\n\nEarlier reviews of this goal rejected the work with this feedback; check whether it has been addressed:\n<earlier_feedback>\n{}\n</earlier_feedback>",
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
    /// The reviewed goal's generation; every goal change starts a new one.
    generation: u64,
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

/// Reviews of the current goal generation, replayed from the agent's events.
/// Setting, resuming, or replacing the goal starts a new generation, so the
/// rejection budget resets with it.
#[derive(Debug, Default)]
struct ReviewHistory {
    /// Replies already reviewed, by inference start.
    reviewed: Vec<EventId>,
    rejections: u64,
    feedback: Vec<String>,
}

impl ReviewHistory {
    fn replay(events: &[Event], generation: u64) -> Self {
        let mut history = Self::default();
        for event in events {
            let EventType::Log(log) = &event.kind else {
                continue;
            };
            let Ok(marker) = serde_json::from_str::<ReviewMarker>(&log.message) else {
                continue;
            };
            if marker.namespace != MARKER_NAMESPACE
                || marker.version != MARKER_VERSION
                || marker.generation != generation
            {
                continue;
            }
            history.reviewed.push(marker.inference_start);
            if marker.verdict == Some(Verdict::Rejected) {
                history.rejections += 1;
                history.feedback.extend(marker.feedback);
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
