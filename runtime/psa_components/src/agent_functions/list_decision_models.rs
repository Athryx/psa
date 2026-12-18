//! `list_decision_models`: the decision models this agent may call right now.

use super::{AgentFunction, BashSurface, CodeModeSurface, FunctionError, StructuredOutput};
use crate::bundles::decision_models::{DecisionAccess, calls::DecisionModelEntry};
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub struct ListDecisionModels {
    access: DecisionAccess,
}

impl ListDecisionModels {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }
}

#[derive(Deserialize, JsonSchema, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct ListDecisionModelsInput {}

impl AgentFunction for ListDecisionModels {
    type Input = ListDecisionModelsInput;
    type Output = ModelListing;

    fn id(&self) -> ToolId {
        ToolId::ListDecisionModels
    }

    fn name(&self) -> &'static str {
        "list_decision_models"
    }

    fn description(&self) -> String {
        "List the decision models you may pass to decide: each has model (the name to pass), name, context_window in tokens, input_modalities and input_cost_per_million_tokens. Returns an empty list when none are usable.".into()
    }

    fn summary(&self) -> String {
        "List the decision models decide may use".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        _input: ListDecisionModelsInput,
        context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> Result<ModelListing, FunctionError> {
        let entries = self.access.list_models(context.session()).await?;
        Ok(ModelListing(entries))
    }
}

impl CodeModeSurface for ListDecisionModels {}
impl BashSurface for ListDecisionModels {}

/// The models, or as text tab-separated lines: model, name, context window,
/// input cost per million tokens; `-` when unknown.
#[derive(Serialize, JsonSchema)]
#[serde(transparent)]
pub struct ModelListing(Vec<DecisionModelEntry>);

impl StructuredOutput for ModelListing {
    fn render_text(&self) -> String {
        if self.0.is_empty() {
            return "No decision models are available.".into();
        }
        let lines: Vec<_> = self
            .0
            .iter()
            .map(|entry| {
                let Some(details) = &entry.details else {
                    return format!("{}\t-\t-\t-", entry.model);
                };
                let context = details
                    .context_window
                    .map_or("-".into(), |tokens| tokens.to_string());
                let cost = details
                    .input_cost_per_million_tokens
                    .map_or("-".into(), |cost| cost.to_string());
                format!("{}\t{}\t{context}\t{cost}", entry.model, details.name)
            })
            .collect();
        lines.join("\n")
    }
}
