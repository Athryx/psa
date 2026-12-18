use super::{
    super::ToolSystemPrompt,
    bash::{
        BashResult, ResultMode, backend_error, format_result, note_latest_call, optional_value,
        yield_duration,
    },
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
pub struct InteractBashArgs {
    /// Name of the background bash session
    session_name: String,
    /// Exact text to write to stdin (no newline added); omit or use empty string to just poll output
    #[serde(default, deserialize_with = "optional_value")]
    #[schemars(with = "String")]
    stdin: Option<String>,
    /// Wait up to this many milliseconds (default 1000 when sending stdin, 10000 when polling, max 300000)
    #[serde(default, deserialize_with = "optional_value")]
    #[schemars(with = "u64")]
    yield_time_ms: Option<f64>,
    #[serde(default, deserialize_with = "optional_value")]
    #[schemars(skip)]
    yield_timeout_ms: Option<f64>,
}

pub struct InteractBash {
    handle: BashHandle,
}

impl InteractBash {
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<InteractBashArgs>("interact_bash", DESCRIPTION, Some(false))
    }

    pub(crate) fn with_handle(handle: BashHandle) -> Self {
        Self { handle }
    }
}

const DESCRIPTION: &str = "Send text to a running bash session's stdin or poll for new stdout/stderr. Returns only output since the previous call (last 2000 lines / 50KB); full combined output stays in its log. Waits up to yield_time_ms (max 300000); defaults to 1000ms when sending stdin, 10000ms when polling.";

impl AgentFunction for InteractBash {
    type Input = InteractBashArgs;
    type Output = ResultClass<BashResult>;

    fn id(&self) -> ToolId {
        ToolId::InteractBash
    }

    fn name(&self) -> &'static str {
        "interact_bash"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(10)
    }

    async fn execute(
        &self,
        arguments: InteractBashArgs,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> Result<ResultClass<BashResult>, FunctionError> {
        note_latest_call(context, &arguments.session_name);
        let fallback = if arguments
            .stdin
            .as_ref()
            .is_some_and(|text| !text.is_empty())
        {
            1000
        } else {
            10000
        };
        let wait = yield_duration(
            arguments.yield_time_ms.or(arguments.yield_timeout_ms),
            fallback,
        )?;
        let result = self
            .handle
            .interact(arguments.session_name, arguments.stdin, wait, cancellation)
            .await
            .map_err(backend_error)?;
        Ok(ResultClass(format_result(result, ResultMode::Interact)))
    }
}

impl CodeModeSurface for InteractBash {
    fn is_async(&self) -> bool {
        true
    }
}

impl ToolSurface for InteractBash {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Send stdin to or poll a background bash session for new output".into()),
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
        let definition = InteractBash::definition();
        let schema = serde_json::to_value(definition.parameters).unwrap();
        assert_eq!(schema["required"], json!(["session_name"]));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["stdin"]["type"], "string");
        assert_eq!(schema["properties"]["yield_time_ms"]["type"], "integer");
        assert!(schema["properties"].get("yield_timeout_ms").is_none());
        for value in [
            json!({"session_name":"bash1"}),
            json!({"session_name":"bash1", "stdin":""}),
            json!({"session_name":"bash1", "stdin":"hello\n", "yield_time_ms":0}),
            json!({"session_name":"bash1", "yield_timeout_ms":1000}),
        ] {
            assert!(parse_tool_arguments::<InteractBashArgs>(value).is_ok());
        }
        for value in [
            json!({}),
            json!({"session_name":1}),
            json!({"session_name":"bash1", "stdin":null}),
            json!({"session_name":"bash1", "yield_time_ms":null}),
            json!({"session_name":"bash1", "yield_timeout_ms":null}),
            json!({"session_name":"bash1", "other":1}),
        ] {
            assert!(parse_tool_arguments::<InteractBashArgs>(value).is_err());
        }
    }
}
