//! Reads the board posts an agent has not read yet, moving its read cursor.

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    board_messages::board_post_value, typed_codemode_execute,
};
use llm_api::api::ToolSchema;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::{MAX_BOARD_PAGE, PrivateEvent, PrivateEventKind};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub struct NewBoardMessages;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct NewBoardMessagesArgs {
    /// Maximum posts to read, 1 to 1000. Call again for the rest.
    #[serde(default = "default_limit")]
    limit: u32,
}

fn default_limit() -> u32 {
    200
}

impl NewBoardMessages {
    async fn execute_typed(
        &self,
        arguments: NewBoardMessagesArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        if arguments.limit == 0 || arguments.limit > MAX_BOARD_PAGE {
            return Err(CodeModeError {
                exception_type: "ValueError".into(),
                message: format!("limit must be between 1 and {MAX_BOARD_PAGE}"),
            });
        }
        let read = async {
            let cursor = read_cursor(context).await?;
            context
                .runtime()
                .load_board_posts(context.session().id, cursor, arguments.limit)
                .await
                .map_err(|error| format!("Could not read the board: {error}"))
        };
        let posts = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(CodeModeError::runtime("Execution cancelled")),
            posts = read => posts,
        }
        .map_err(CodeModeError::runtime)?;

        // The cursor is saved with this codemode call's result, so it only
        // moves once the agent has been given what it read.
        if let Some(last) = posts.last() {
            context
                .stage_private_event(PrivateEvent::BoardCursor(last.id))
                .map_err(CodeModeError::runtime)?;
        }
        let agent = context.agent();
        posts
            .iter()
            .filter(|post| post.sender != agent.id)
            .map(|post| board_post_value(post, agent))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array)
    }
}

/// The newest post already read: staged earlier in this codemode call, or saved.
async fn read_cursor(context: &AgentContext<'_>) -> Result<u64, String> {
    let event = match context.staged_private_event(PrivateEventKind::BoardCursor) {
        Some(event) => Some(event),
        None => context
            .load_latest_private_event(PrivateEventKind::BoardCursor)
            .await
            .map_err(|error| format!("Could not load the board cursor: {error}"))?,
    };
    Ok(match event {
        Some(PrivateEvent::BoardCursor(post)) => post,
        _ => 0,
    })
}

impl CodeModeFunction for NewBoardMessages {
    fn definition(&self) -> CodeModeFunctionDefinition {
        CodeModeFunctionDefinition {
            name: "new_board_messages".into(),
            description: "Return the message board posts by other agents that you have not read with this function yet, oldest first, as dicts like board_messages returns, and mark them read. Returns at most limit posts; call again for more. Not async; do not await.".into(),
            parameters: ToolSchema::for_type::<NewBoardMessagesArgs>(),
        }
    }

    fn return_annotation(&self) -> &'static str {
        "list[dict]"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(NewBoardMessagesArgs, execute_typed);
}
