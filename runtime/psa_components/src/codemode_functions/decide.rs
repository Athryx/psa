//! `decide`: ask a decision model typed questions about text or JSON state.
//!
//! Decision models return probabilities in one request instead of generating
//! text, which makes them cheap enough to run over large amounts of data. Every
//! call is recorded as a public `DecisionCall` event.

use psa_store::NewEvent;
use std::{collections::BTreeMap, time::Duration};

use llm_api::api::{HistoryItemKind, ToolSchema, decisions::DecisionQuestion};
use psa::api::{DecisionCall, events::EventType};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    typed_codemode_execute,
};
use crate::bundles::decision_models::{
    DecisionAccess,
    calls::{DecideError, Decision},
};
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};

pub struct Decide {
    access: DecisionAccess,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct DecideArgs {
    /// Decision model from list_decision_models(). May be omitted when the
    /// agent has a default decision model.
    #[serde(default)]
    pub(super) model: Option<String>,
    /// What to evaluate: a string, a JSON object, or a list of parts
    /// evaluated together.
    pub(super) state: Value,
    /// Your own key for each question, mapped to the question.
    pub(super) questions: BTreeMap<String, DecisionQuestion>,
}

impl Decide {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }

    async fn execute_typed(
        &self,
        arguments: DecideArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        let decision = self
            .access
            .decide(
                context.session(),
                arguments.model.as_deref(),
                arguments.state,
                arguments.questions,
                &mut cancellation,
            )
            .await
            .map_err(|error| match error {
                DecideError::Invalid(message) => value_error(&message),
                DecideError::Failed(message) | DecideError::Cancelled(message) => {
                    CodeModeError::runtime(message)
                }
            })?;

        let value = decision
            .answers()
            .map(|answers| serde_json::to_value(answers).unwrap_or_default())
            .map_err(CodeModeError::runtime);
        record_call(context, decision).await;
        value
    }
}

fn value_error(message: &str) -> CodeModeError {
    CodeModeError {
        exception_type: "ValueError".into(),
        message: message.into(),
    }
}

async fn record_call(context: &mut AgentContext<'_>, decision: Decision) {
    let call: DecisionCall = decision.into_record(current_codemode_call_id(context));
    let saved = context
        .save_events(&[NewEvent::new(EventType::DecisionCall(call))])
        .await;
    // The provider has already answered and charged; losing the record must not
    // lose the result.
    if let Err(error) = saved {
        tracing::warn!(%error, "could not record decision call");
    }
}

/// The CodeMode tool call that is currently executing: the newest `codemode`
/// call without a result. CodeMode runs sequentially, so there is at most one.
fn current_codemode_call_id(context: &AgentContext<'_>) -> Option<String> {
    let mut resolved = std::collections::HashSet::new();
    for item in context.projection().items().iter().rev() {
        match &item.kind {
            HistoryItemKind::ToolResult(result) => {
                resolved.insert(result.call_id.as_str());
            }
            HistoryItemKind::ToolCall(call)
                if call.name == "codemode" && !resolved.contains(call.call_id.as_str()) =>
            {
                return Some(call.call_id.clone());
            }
            _ => {}
        }
    }
    None
}

impl CodeModeFunction for Decide {
    fn is_async(&self) -> bool {
        true
    }

    fn return_annotation(&self) -> &'static str {
        "dict"
    }

    fn definition(&self) -> CodeModeFunctionDefinition {
        CodeModeFunctionDefinition {
            name: "decide".into(),
            description: "Ask a decision model typed questions about state (a string, a JSON object, or a list of parts) and get probabilities back in one cheap request; it generates no text. Use it to classify, filter or score large amounts of data, and run many calls concurrently with asyncio.gather. questions maps your own key to a question: {type: \"noul\", instructions} is yes/no; {type: \"choice\", instructions, criteria: {option: description}} picks one option; {type: \"score\", instructions, criteria: [lowest, ..., highest]} rates on a scale. Returns {model, cost, answers} where answers maps each key to {type, noul | choice | score, confidence, probabilities}, or None when the model refused or did not answer; None is not a negative verdict. See list_decision_models() for models.".into(),
            parameters: ToolSchema::for_type::<DecideArgs>(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(DecideArgs, execute_typed);
}
