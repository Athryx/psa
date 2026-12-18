use crate::tools::messaging::{bound_result, require_messaging};
use crate::{
    agent_functions::{AgentFunction, CodeModeSurface, FunctionError, ToolSurface},
    bundles::messaging::SessionMessaging,
};
use llm_api::api::ToolDefinition;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WaitMessageArgs {
    /// Seconds, greater than zero and at most 600; defaults to 120.
    #[serde(
        default,
        deserialize_with = "crate::tools::messaging::deserialize_present"
    )]
    #[schemars(schema_with = "timeout_schema")]
    timeout: Option<f64>,
}
fn timeout_schema(_generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
    schemars::json_schema!({"type":"number","exclusiveMinimum":0,"maximum":600})
}
pub struct WaitMessage {
    handle: SessionMessaging,
}
impl WaitMessage {
    pub fn with_handle(handle: SessionMessaging) -> Self {
        Self { handle }
    }
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<WaitMessageArgs>("wait_message", DESCRIPTION, Some(false))
    }
}

const DESCRIPTION: &str = "Wait for a message from another agent or the user, such as a child's final answer. timeout is in seconds (default 120, maximum 600). Fails immediately when no other agent is running, since no message could arrive.";

impl AgentFunction for WaitMessage {
    type Input = WaitMessageArgs;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::WaitMessage
    }

    fn name(&self) -> &'static str {
        "wait_message"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    async fn execute(
        &self,
        args: WaitMessageArgs,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let timeout = args.timeout.unwrap_or(120.0);
        if !timeout.is_finite() || timeout <= 0.0 || timeout > 600.0 {
            return Err(FunctionError::invalid_value(
                "timeout must be >0 and <=600 seconds",
            ));
        }
        let handle = require_messaging(&self.handle, context)?;
        bound_result(handle.wait(context, timeout, cancellation).await)
    }
}

impl ToolSurface for WaitMessage {}

impl CodeModeSurface for WaitMessage {
    fn is_async(&self) -> bool {
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;
    #[test]
    fn optional_seconds_and_closed_schema() {
        assert!(parse_tool_arguments::<WaitMessageArgs>(json!({})).is_ok());
        assert!(parse_tool_arguments::<WaitMessageArgs>(json!({"timeout":2.5})).is_ok());
        assert!(parse_tool_arguments::<WaitMessageArgs>(json!({"timeout":"2"})).is_err());
        assert!(parse_tool_arguments::<WaitMessageArgs>(json!({"timeout":null})).is_err());
        assert!(parse_tool_arguments::<WaitMessageArgs>(json!({"unexpected":1})).is_err());
        let parameters = serde_json::to_value(WaitMessage::definition().parameters).unwrap();
        assert_eq!(parameters["properties"]["timeout"]["maximum"], 600);
        assert_eq!(parameters["properties"]["timeout"]["exclusiveMinimum"], 0);
    }
}
