//! `list-decision-models`: the decision models `decide` may use.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, CommandError, CommandOutput,
    board_messages::failure, typed_bash_execute,
};
use crate::bundles::decision_models::{DecisionAccess, calls::DecisionModelEntry};
use psa_agents::cancellation::Cancellation;
use std::time::Duration;

pub const LIST_DECISION_MODELS: &str = "list-decision-models";

#[derive(clap::Args)]
struct ListDecisionModelsArgs {}

pub struct ListDecisionModels {
    access: DecisionAccess,
}

impl ListDecisionModels {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }

    async fn execute_typed(
        &self,
        _arguments: ListDecisionModelsArgs,
        _stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        _cancellation: Cancellation,
    ) -> Result<ModelListing, CommandError> {
        let session = context
            .load_session()
            .await
            .map_err(|error| failure(LIST_DECISION_MODELS, error))?;
        let entries = self
            .access
            .list_models(&session)
            .await
            .map_err(|error| failure(LIST_DECISION_MODELS, error))?;
        Ok(ModelListing(entries))
    }
}

impl BashFunction for ListDecisionModels {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: LIST_DECISION_MODELS.into(),
            summary: "List the decision models decide may use".into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_bash_execute!(ListDecisionModelsArgs, ModelListing, execute_typed);
}

/// Tab-separated lines: model, name, context window, input cost per million
/// tokens; `-` when unknown.
struct ModelListing(Vec<DecisionModelEntry>);

impl CommandOutput for ModelListing {
    const JSON: bool = true;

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

    fn render_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}
