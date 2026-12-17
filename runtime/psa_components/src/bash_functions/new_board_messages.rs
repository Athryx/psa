//! `new-board-messages`: read the board posts the agent has not read yet.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, CommandError,
    board_messages::{BoardListing, failure, load_reader, usage},
    typed_bash_execute,
};
use crate::bundles::messaging::board;
use psa_agents::cancellation::Cancellation;
use psa_store::{PrivateEvent, PrivateEventKind};
use std::time::Duration;

pub const NEW_BOARD_MESSAGES: &str = "new-board-messages";

#[derive(clap::Args)]
struct NewBoardMessagesArgs {
    /// Maximum posts to read, 1 to 1000. Run again for the rest.
    #[arg(long, default_value_t = board::DEFAULT_PAGE)]
    limit: u32,
}

pub struct NewBoardMessages;

impl NewBoardMessages {
    async fn execute_typed(
        &self,
        arguments: NewBoardMessagesArgs,
        _stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        _cancellation: Cancellation,
    ) -> Result<BoardListing, CommandError> {
        board::validate_page_limit(arguments.limit)
            .map_err(|error| usage(NEW_BOARD_MESSAGES, error))?;
        let reader = load_reader(NEW_BOARD_MESSAGES, context).await?;
        let cursor = match context
            .load_latest_private_event(PrivateEventKind::BoardCursor)
            .await
        {
            Ok(Some(PrivateEvent::BoardCursor(post))) => post,
            Ok(_) => 0,
            Err(error) => {
                let message = format!("could not load the read position: {error}");
                return Err(failure(NEW_BOARD_MESSAGES, message));
            }
        };
        let posts = board::read_new_posts(
            context.runtime(),
            context.session_id(),
            &reader,
            cursor,
            arguments.limit,
        )
        .await
        .map_err(|error| failure(NEW_BOARD_MESSAGES, error))?;

        // Saved with this call's record, before the output is returned, and
        // shared with CodeMode's new_board_messages.
        if let Some(cursor) = posts.cursor {
            context.stage_private_event(PrivateEvent::BoardCursor(cursor));
        }
        Ok(BoardListing(posts.entries))
    }
}

impl BashFunction for NewBoardMessages {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: NEW_BOARD_MESSAGES.into(),
            summary: "Show board posts by other agents you have not read yet, and mark them read"
                .into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_bash_execute!(NewBoardMessagesArgs, BoardListing, execute_typed);
}
