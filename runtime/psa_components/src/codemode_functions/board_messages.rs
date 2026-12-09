//! Reads the session message board from CodeMode, leaving filtering to Python.

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    typed_codemode_execute,
};
use llm_api::api::ToolSchema;
use psa::api::BoardPost;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::MAX_BOARD_PAGE;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;
use time::format_description::well_known::Rfc3339;

pub struct BoardMessages;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BoardMessagesArgs {
    /// Return posts with IDs greater than this; 0 starts at the first post.
    #[serde(default)]
    after: u64,
    /// Maximum posts to return, 1 to 1000.
    #[serde(default = "default_limit")]
    limit: u32,
}

fn default_limit() -> u32 {
    200
}

impl BoardMessages {
    async fn execute_typed(
        &self,
        arguments: BoardMessagesArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        if arguments.limit == 0 || arguments.limit > MAX_BOARD_PAGE {
            return Err(CodeModeError {
                exception_type: "ValueError".into(),
                message: format!("limit must be between 1 and {MAX_BOARD_PAGE}"),
            });
        }
        let posts = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(CodeModeError::runtime("Execution cancelled")),
            posts = context.runtime().load_board_posts(
                context.session().id,
                arguments.after,
                arguments.limit,
            ) => posts,
        }
        .map_err(|error| CodeModeError::runtime(format!("Could not read the board: {error}")))?;
        let agent = context.agent();
        posts
            .iter()
            .map(|post| board_post_value(post, agent))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array)
    }
}

/// The dict a post becomes in Python.
pub(crate) fn board_post_value(
    post: &BoardPost,
    reader: &psa_agents::Agent,
) -> Result<Value, CodeModeError> {
    let timestamp = post
        .timestamp
        .format(&Rfc3339)
        .map_err(|error| CodeModeError::runtime(error.to_string()))?;
    let mentioned_you =
        post.sender != reader.id && (post.everyone || post.mentions.contains(&reader.name));
    Ok(json!({
        "id": post.id,
        "sender": post.sender_name,
        "everyone": post.everyone,
        "mentions": post.mentions,
        "mentioned_you": mentioned_you,
        "text": post.content,
        "timestamp": timestamp,
    }))
}

impl CodeModeFunction for BoardMessages {
    fn definition(&self) -> CodeModeFunctionDefinition {
        CodeModeFunctionDefinition {
            name: "board_messages".into(),
            description: "Return message board posts with IDs greater than after, oldest first, as dicts with keys id, sender, everyone, mentions (names), mentioned_you, text, and timestamp (RFC 3339). Filter them in Python. Not async; do not await.".into(),
            parameters: ToolSchema::for_type::<BoardMessagesArgs>(),
        }
    }

    fn return_annotation(&self) -> &'static str {
        "list[dict]"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(BoardMessagesArgs, execute_typed);
}
