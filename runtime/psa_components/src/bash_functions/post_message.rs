//! `post-message`: post to the session message board.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, CommandError,
    board_messages::{failure, load_reader, usage},
    typed_bash_execute,
};
use crate::bundles::messaging::{SessionMessaging, board};
use psa_agents::cancellation::Cancellation;
use std::time::Duration;

pub const POST_MESSAGE: &str = "post-message";

#[derive(clap::Args)]
struct PostMessageArgs {
    /// The message; read from stdin when omitted.
    message: Option<String>,
    /// Agent to deliver the post to as a message, or "everyone" for every
    /// other agent on the board. Repeat for more agents.
    #[arg(long = "mention", value_name = "NAME")]
    mentions: Vec<String>,
}

pub struct PostMessage {
    messaging: SessionMessaging,
}

impl PostMessage {
    pub(crate) fn with_handle(messaging: SessionMessaging) -> Self {
        Self { messaging }
    }

    async fn execute_typed(
        &self,
        arguments: PostMessageArgs,
        stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        _cancellation: Cancellation,
    ) -> Result<String, CommandError> {
        let message = match (arguments.message, stdin) {
            (Some(message), _) => message,
            (None, Some(input)) => String::from_utf8(input)
                .map_err(|_| usage(POST_MESSAGE, "stdin is not UTF-8 text"))?,
            (None, None) => {
                return Err(usage(POST_MESSAGE, "give a message or pipe one on stdin"));
            }
        };
        let poster = load_reader(POST_MESSAGE, context).await?;
        board::post_message(
            &self.messaging,
            context.runtime(),
            context.session_id(),
            &poster,
            message.trim_end_matches('\n'),
            &arguments.mentions,
        )
        .await
        .map_err(|error| failure(POST_MESSAGE, error))
    }
}

impl BashFunction for PostMessage {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: POST_MESSAGE.into(),
            summary: "Post to the message board; mentioned agents also get it as a message".into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    typed_bash_execute!(PostMessageArgs, String, execute_typed);
}
