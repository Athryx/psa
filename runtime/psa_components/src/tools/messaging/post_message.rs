//! `post_message`: post to the session message board. A tool, a CodeMode
//! function and a bash command.

use crate::{
    agent_functions::{
        AgentFunction, BashSurface, CodeModeSurface, CommandInput, FunctionError,
        FunctionErrorKind, ToolSurface,
    },
    bundles::messaging::{SessionMessaging, board},
};
use llm_api::api::ToolDefinition;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PostMessageInput {
    message: String,
    /// Agent names from list_agents, or "everyone" for every other agent on the
    /// board. Mentioned agents get the post as a message. Omit to only post.
    #[serde(default)]
    mentions: Vec<String>,
}

/// The command's arguments: the message may come from stdin instead.
#[derive(clap::Args)]
pub struct PostMessageArgs {
    /// The message; read from stdin when omitted.
    message: Option<String>,
    /// Agent to deliver the post to as a message, or "everyone" for every
    /// other agent on the board. Repeat for more agents.
    #[arg(long = "mention", value_name = "NAME")]
    mentions: Vec<String>,
}

impl CommandInput for PostMessageInput {
    type Args = PostMessageArgs;

    fn from_command(args: PostMessageArgs, stdin: Option<Vec<u8>>) -> Result<Self, FunctionError> {
        let message = match (args.message, stdin) {
            (Some(message), _) => message,
            (None, Some(input)) => String::from_utf8(input)
                .map_err(|_| FunctionError::invalid_value("stdin is not UTF-8 text"))?,
            (None, None) => {
                return Err(FunctionError::invalid_value(
                    "give a message or pipe one on stdin",
                ));
            }
        };
        Ok(Self {
            message: message.trim_end_matches('\n').to_owned(),
            mentions: args.mentions,
        })
    }
}

pub struct PostMessage {
    handle: SessionMessaging,
}

const DESCRIPTION: &str = "Post a message to this session's message board, where every agent with the board can read it. Mentioned agents also receive it as a message, and an idle one resumes work to handle it.";

impl PostMessage {
    pub fn with_handle(handle: SessionMessaging) -> Self {
        Self { handle }
    }

    /// The tool definition, without a session.
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<PostMessageInput>("post_message", DESCRIPTION, Some(false))
    }
}

impl AgentFunction for PostMessage {
    type Input = PostMessageInput;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::PostMessage
    }

    fn name(&self) -> &'static str {
        "post_message"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn summary(&self) -> String {
        "Post to the message board; mentioned agents also get it as a message".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    async fn execute(
        &self,
        input: PostMessageInput,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let operation = board::post_message(
            &self.handle,
            context.runtime(),
            context.session().id,
            context.agent(),
            &input.message,
            &input.mentions,
        );
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => {
                return Err(FunctionError::new(FunctionErrorKind::Cancelled, "Message post cancelled"));
            }
            result = operation => result,
        };
        let result = match result {
            Ok((report, links)) => {
                super::record_deliveries(context, links).await;
                Ok(report)
            }
            Err(error) => Err(error),
        };
        super::bound_result(result)
    }
}

impl ToolSurface for PostMessage {}

impl CodeModeSurface for PostMessage {
    fn is_async(&self) -> bool {
        true
    }
}

impl BashSurface for PostMessage {}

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
            assert!(parse_tool_arguments::<PostMessageInput>(value).is_ok());
        }
        for value in [
            json!({"mentions":["worker"]}),
            json!({"message":"hi","mentions":"worker"}),
            json!({"message":"hi","extra":0}),
        ] {
            assert!(parse_tool_arguments::<PostMessageInput>(value).is_err());
        }
    }
}
