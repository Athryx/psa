//! `new_board_messages`: read the posts the agent has not read yet, moving its
//! read cursor.

use super::{
    AgentFunction, BashSurface, CodeModeSurface, FunctionError, board_messages::BoardListing,
};
use crate::bundles::messaging::board;
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::{PrivateEvent, PrivateEventKind};
use schemars::JsonSchema;
use serde::Deserialize;
use std::time::Duration;

pub struct NewBoardMessages;

#[derive(Deserialize, JsonSchema, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct NewBoardMessagesInput {
    /// Maximum posts to read, 1 to 1000. Call again for the rest.
    #[serde(default = "default_limit")]
    #[arg(long, default_value_t = board::DEFAULT_PAGE)]
    limit: u32,
}

fn default_limit() -> u32 {
    board::DEFAULT_PAGE
}

impl AgentFunction for NewBoardMessages {
    type Input = NewBoardMessagesInput;
    type Output = BoardListing;

    fn id(&self) -> ToolId {
        ToolId::NewBoardMessages
    }

    fn name(&self) -> &'static str {
        "new_board_messages"
    }

    fn description(&self) -> String {
        "Return the message board posts by other agents that you have not read with this function yet, oldest first, like board_messages, and mark them read. Returns at most limit posts; call again for more.".into()
    }

    fn summary(&self) -> String {
        "Show board posts by other agents you have not read yet, and mark them read".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        input: NewBoardMessagesInput,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<BoardListing, FunctionError> {
        board::validate_page_limit(input.limit).map_err(FunctionError::invalid_value)?;
        let read = async {
            let cursor = read_cursor(context).await?;
            board::read_new_posts(
                context.runtime(),
                context.session().id,
                context.agent(),
                cursor,
                input.limit,
            )
            .await
        };
        let posts = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            posts = read => posts?,
        };

        // Saved with the call's record (the codemode call's result, or the
        // command's call), so the cursor only moves once the agent has been
        // given what it read. Both surfaces share it.
        if let Some(cursor) = posts.cursor {
            context.stage_private_event(PrivateEvent::BoardCursor(cursor))?;
        }
        Ok(BoardListing(posts.entries))
    }
}

impl CodeModeSurface for NewBoardMessages {}
impl BashSurface for NewBoardMessages {}

/// The newest post already read: staged earlier in this call, or saved.
async fn read_cursor(context: &AgentContext<'_>) -> Result<u64, String> {
    let event = context
        .load_latest_private_event(PrivateEventKind::BoardCursor)
        .await
        .map_err(|error| format!("Could not load the board cursor: {error}"))?;
    Ok(match event {
        Some(PrivateEvent::BoardCursor(post)) => post,
        _ => 0,
    })
}
