//! `list_decision_models`: the decision models this agent may call right now.

use std::time::Duration;

use llm_api::api::ToolSchema;
use schemars::JsonSchema;
use serde::Deserialize;

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    typed_codemode_execute,
};
use crate::bundles::decision_models::DecisionAccess;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};

pub struct ListDecisionModels {
    access: DecisionAccess,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListDecisionModelsArgs {}

impl ListDecisionModels {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }

    async fn execute_typed(
        &self,
        _arguments: ListDecisionModelsArgs,
        context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        let entries = self
            .access
            .list_models(context.session())
            .await
            .map_err(CodeModeError::runtime)?;
        Ok(serde_json::to_value(entries).unwrap_or_default())
    }
}

impl CodeModeFunction for ListDecisionModels {
    fn return_annotation(&self) -> &'static str {
        "list[dict]"
    }

    fn definition(&self) -> CodeModeFunctionDefinition {
        CodeModeFunctionDefinition {
            name: "list_decision_models".into(),
            description: "List the decision models you may pass to decide(): each has model (the name to pass), name, context_window in tokens, input_modalities and input_cost_per_million_tokens. Returns an empty list when none are usable. Not async; do not await.".into(),
            parameters: ToolSchema::for_type::<ListDecisionModelsArgs>(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(ListDecisionModelsArgs, execute_typed);
}
