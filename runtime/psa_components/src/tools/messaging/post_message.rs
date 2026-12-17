use super::format_tool_output;
use crate::{
    bundles::messaging::{SessionMessaging, board},
    tools::{Tool, ToolOutput, typed_tool_execute},
};
use llm_api::api::ToolDefinition;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PostMessageArgs {
    message: String,
    /// Agent names from list_agents, or "everyone" for every other agent on the
    /// board. Mentioned agents get the post as a message. Omit to only post.
    #[serde(default)]
    mentions: Vec<String>,
}

pub struct PostMessage {
    handle: SessionMessaging,
}

impl PostMessage {
    pub fn with_handle(handle: SessionMessaging) -> Self {
        Self { handle }
    }

    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<PostMessageArgs>(
            "post_message",
            "Post a message to this session's message board, where every agent with the board can read it. Mentioned agents also receive it as a message, and an idle one resumes work to handle it.",
            Some(false),
        )
    }

    async fn execute_typed(
        &self,
        args: PostMessageArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> ToolOutput {
        let operation = board::post_message(
            &self.handle,
            context.runtime(),
            context.session().id,
            context.agent(),
            &args.message,
            &args.mentions,
        );
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err("Message post cancelled".into()),
            result = operation => result,
        };
        format_tool_output(result)
    }
}

impl Tool for PostMessage {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::PostMessage
    }

    fn tool_definition(&self) -> ToolDefinition {
        Self::definition()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    typed_tool_execute!(PostMessageArgs, execute_typed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    #[test]
    fn mentions_are_optional_names() {
        for value in [
            json!({"message":"hi"}),
            json!({"message":"hi","mentions":[]}),
            json!({"message":"hi","mentions":["everyone","worker"]}),
        ] {
            assert!(parse_tool_arguments::<PostMessageArgs>(value).is_ok());
        }
        for value in [
            json!({"mentions":["worker"]}),
            json!({"message":"hi","mentions":"worker"}),
            json!({"message":"hi","extra":0}),
        ] {
            assert!(parse_tool_arguments::<PostMessageArgs>(value).is_err());
        }
    }
}
