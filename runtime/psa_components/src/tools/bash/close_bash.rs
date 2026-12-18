use super::{
    super::ToolSystemPrompt,
    bash::{BashResult, ResultMode, backend_error, format_result, note_latest_call},
};
use crate::{
    agent_functions::{AgentFunction, CodeModeSurface, FunctionError, ResultClass, ToolSurface},
    bundles::bash::BashHandle,
};
use llm_api::api::ToolDefinition;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseBashArgs {
    /// Name of the background bash session to kill
    session_name: String,
}

pub struct CloseBash {
    handle: BashHandle,
}

impl CloseBash {
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<CloseBashArgs>("close_bash", DESCRIPTION, Some(false))
    }

    pub(crate) fn with_handle(handle: BashHandle) -> Self {
        Self { handle }
    }
}

const DESCRIPTION: &str = "Kill a background bash session and its process tree. Returns output since the last poll (last 2000 lines / 50KB); its full output log is retained.";

impl AgentFunction for CloseBash {
    type Input = CloseBashArgs;
    type Output = ResultClass<BashResult>;

    fn id(&self) -> ToolId {
        ToolId::CloseBash
    }

    fn name(&self) -> &'static str {
        "close_bash"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(10)
    }

    async fn execute(
        &self,
        arguments: CloseBashArgs,
        context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> Result<ResultClass<BashResult>, FunctionError> {
        note_latest_call(context, &arguments.session_name);
        let result = self
            .handle
            .close(arguments.session_name)
            .await
            .map_err(backend_error)?;
        Ok(ResultClass(format_result(result, ResultMode::Close)))
    }
}

impl CodeModeSurface for CloseBash {
    fn is_async(&self) -> bool {
        true
    }
}

impl ToolSurface for CloseBash {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Stop a background bash session by name".into()),
            rules: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    #[test]
    fn schema_and_arguments_match_reference() {
        let definition = CloseBash::definition();
        let schema = serde_json::to_value(definition.parameters).unwrap();
        assert_eq!(schema["required"], json!(["session_name"]));
        assert_eq!(schema["additionalProperties"], false);
        assert!(parse_tool_arguments::<CloseBashArgs>(json!({"session_name":"bash1"})).is_ok());
        for value in [
            json!({}),
            json!({"session_name":null}),
            json!({"session_name":1}),
            json!({"session_name":"bash1", "extra":true}),
        ] {
            assert!(parse_tool_arguments::<CloseBashArgs>(value).is_err());
        }
    }
}
