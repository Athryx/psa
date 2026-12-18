use super::ExecutionMode;
use crate::{
    agent_functions::{AgentFunction, FunctionError, ToolSurface},
    prompts,
};
use llm_api::api::ToolDefinition;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_codemode::MontyEngine;
use psa_store::PrivateEvent;
use schemars::JsonSchema;
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResetCodeModeArgs {}

pub struct ResetCodeMode {
    engine: Arc<MontyEngine>,
}

const DESCRIPTION: &str = "Start a fresh codemode Python REPL when the current one is unusable. Conversation history and external effects are unaffected.";

impl ResetCodeMode {
    pub(crate) fn new(engine: Arc<MontyEngine>) -> Self {
        Self { engine }
    }

    pub(super) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<ResetCodeModeArgs>("reset_codemode", DESCRIPTION, Some(false))
    }
}

/// A tool only, like `codemode`.
impl AgentFunction for ResetCodeMode {
    type Input = ResetCodeModeArgs;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::ResetCodeMode
    }

    fn name(&self) -> &'static str {
        "reset_codemode"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(3)
    }

    async fn execute(
        &self,
        _arguments: ResetCodeModeArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let snapshot = self
            .engine
            .reset(&mut cancellation)
            .await
            .map_err(|error| {
                let message = format!("Reset failed; REPL state is unchanged. {error}");
                FunctionError::failed(prompts::truncate_middle(&message, 16_000))
            })?;

        context.stage_private_event(PrivateEvent::CodeModeSnapshot(snapshot))?;
        Ok(
            "Python REPL reset. Earlier codemode outputs remain available through prior_results."
                .into(),
        )
    }
}

impl ToolSurface for ResetCodeMode {
    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Sequential
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    #[test]
    fn definition_has_a_closed_empty_object_schema() {
        let definition = ResetCodeMode::definition();
        assert_eq!(definition.name, "reset_codemode");
        assert_eq!(definition.strict, Some(false));
        let schema = definition.parameters.as_value();
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert!(
            schema
                .get("properties")
                .is_none_or(|value| value == &json!({}))
        );
        assert!(
            definition
                .parameters
                .validate_openai_parameters(definition.strict)
                .is_ok()
        );
    }

    #[test]
    fn typed_arguments_require_an_empty_object() {
        assert!(parse_tool_arguments::<ResetCodeModeArgs>(json!({})).is_ok());
        for arguments in [
            json!({"code": "pass"}),
            json!(null),
            json!([]),
            json!("reset"),
        ] {
            assert!(parse_tool_arguments::<ResetCodeModeArgs>(arguments).is_err());
        }
    }

    #[test]
    fn reset_is_sequential_and_uses_bounded_cancellation_grace() {
        let tool = ResetCodeMode::new(Arc::new(MontyEngine::new("monty")));
        assert_eq!(
            crate::tools::Tool::execution_mode(&tool),
            ExecutionMode::Sequential
        );
        assert_eq!(
            crate::tools::Tool::cancellation_timeout(&tool),
            Duration::from_secs(3)
        );
    }
}
