use crate::{
    agent_functions::{AgentFunction, FunctionError, ToolSurface},
    bundles::goal::{GoalHandle, GoalOperation},
    tools::{ExecutionMode, ToolSystemPrompt},
};
use llm_api::api::ToolDefinition;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetGoalArgs {
    /// The user's explicit goal
    goal: String,
}

pub struct SetGoal {
    handle: GoalHandle,
}

impl SetGoal {
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<SetGoalArgs>("set_goal", DESCRIPTION, Some(false))
    }

    pub(crate) fn with_handle(handle: GoalHandle) -> Self {
        Self { handle }
    }
}

const DESCRIPTION: &str = "Set or replace the current goal and start running it. Call only when the user asks in a message for a new goal. Goals the user sets with /goal are already active; do not call this for them.";

impl AgentFunction for SetGoal {
    type Input = SetGoalArgs;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::SetGoal
    }

    fn name(&self) -> &'static str {
        "set_goal"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(3)
    }

    async fn execute(
        &self,
        arguments: SetGoalArgs,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let operation = GoalOperation::Set(arguments.goal);
        Ok(self
            .handle
            .execute(operation, context, cancellation)
            .await?)
    }
}

impl ToolSurface for SetGoal {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt { tools: None, rules: vec!["Call set_goal only when the user asks in a message to set a new goal; do not turn ordinary requests into goals. A goal the user set with /goal is already active, so never call set_goal to confirm or restate it.".into()] }
    }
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
    fn schema_and_typed_arguments_match_pi() {
        let definition = SetGoal::definition();
        let schema = serde_json::to_value(&definition.parameters).unwrap();
        assert_eq!(definition.name, "set_goal");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["goal"]));
        assert_eq!(schema["properties"]["goal"]["type"], "string");
        assert!(parse_tool_arguments::<SetGoalArgs>(json!({"goal":"explicit"})).is_ok());
        for args in [
            json!({}),
            json!({"goal":null}),
            json!({"goal":1}),
            json!({"goal":"x","extra":true}),
        ] {
            assert!(parse_tool_arguments::<SetGoalArgs>(args).is_err());
        }
    }
}
