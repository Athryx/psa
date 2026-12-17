//! Reads the board posts an agent has not read yet, moving its read cursor.

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    board_messages::{entries_value, value_error},
    typed_codemode_execute,
};
use crate::bundles::messaging::board;
use llm_api::api::ToolSchema;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::{PrivateEvent, PrivateEventKind};
use schemars::JsonSchema;
use serde::Deserialize;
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
    board::DEFAULT_PAGE
}

impl NewBoardMessages {
    async fn execute_typed(
        &self,
        arguments: NewBoardMessagesArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        board::validate_page_limit(arguments.limit).map_err(value_error)?;
        let read = async {
            let cursor = read_cursor(context).await?;
            board::read_new_posts(
                context.runtime(),
                context.session().id,
                context.agent(),
                cursor,
                arguments.limit,
            )
            .await
        };
        let posts = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(CodeModeError::runtime("Execution cancelled")),
            posts = read => posts,
        }
        .map_err(CodeModeError::runtime)?;

        // The cursor is saved with this codemode call's result, so it only
        // moves once the agent has been given what it read.
        if let Some(cursor) = posts.cursor {
            context
                .stage_private_event(PrivateEvent::BoardCursor(cursor))
                .map_err(CodeModeError::runtime)?;
        }
        Ok(entries_value(&posts.entries))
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
