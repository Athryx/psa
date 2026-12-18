use super::{bound_result, find_agent_by_name, record_deliveries, require_messaging};
use crate::{
    agent_functions::{
        AgentFunction, CodeModeSurface, FunctionError, FunctionErrorKind, ToolSurface,
    },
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
pub struct SendMessageArgs {
    /// Name of the receiving agent, as shown by list_agents.
    agent_name: String,
    message: String,
}

pub struct SendMessage {
    handle: SessionMessaging,
}

const DESCRIPTION: &str = "Send a message to another agent in this session, such as a child you started or your parent. The message is attributed to you, and an idle agent resumes work to handle it.";

impl SendMessage {
    pub fn with_handle(handle: SessionMessaging) -> Self {
        Self { handle }
    }

    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<SendMessageArgs>("send_message", DESCRIPTION, Some(false))
    }
}

impl AgentFunction for SendMessage {
    type Input = SendMessageArgs;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::SendMessage
    }

    fn name(&self) -> &'static str {
        "send_message"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    async fn execute(
        &self,
        args: SendMessageArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let handle = require_messaging(&self.handle, context).map_err(FunctionError::failed)?;
        let SendMessageArgs {
            agent_name: name,
            message,
        } = args;
        if message.trim().is_empty() {
            return Err(FunctionError::invalid_value("message must be nonempty"));
        }

        let caller = context.agent().id;
        let operation = async {
            let _guard = handle.begin_operation()?;
            let agents = context
                .runtime()
                .list_agents(context.session().id)
                .await
                .map_err(|error| error.to_string())?;
            let target = find_agent_by_name(&agents, caller, &name)?;

            let link = context
                .runtime()
                .send_subagent_message(
                    context.session().id,
                    target,
                    context.agent(),
                    crate::prompts::text(message),
                )
                .await
                .map_err(|error| error.to_string())?;
            handle.note_delivery(target.id);
            Ok((format!("Message sent to \"{}\".", target.name), link))
        };
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                return Err(FunctionError::new(FunctionErrorKind::Cancelled, "Message send cancelled"));
            }
            result = operation => result,
        };
        let result = match result {
            Ok((text, link)) => {
                record_deliveries(context, vec![link]).await;
                Ok(text)
            }
            Err(error) => Err(error),
        };
        bound_result(result)
    }
}

impl ToolSurface for SendMessage {}

impl CodeModeSurface for SendMessage {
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
    fn rejects_missing_extra_and_wrong_type() {
        assert!(
            parse_tool_arguments::<SendMessageArgs>(json!({"agent_name":"peer","message":"hi"}))
                .is_ok()
        );
        for value in [
            json!({"agent_name":"peer"}),
            json!({"agent_name":1,"message":"hi"}),
            json!({"agent_name":"peer","message":"hi","extra":0}),
        ] {
            assert!(parse_tool_arguments::<SendMessageArgs>(value).is_err());
        }
    }
}
