//! `board-messages`: read the session message board.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, CommandError, CommandOutput,
    typed_bash_execute,
};
use crate::bundles::messaging::board::{self, BoardEntry};
use psa_agents::cancellation::Cancellation;
use std::time::Duration;

pub const BOARD_MESSAGES: &str = "board-messages";

#[derive(clap::Args)]
struct BoardMessagesArgs {
    /// Show posts with IDs greater than this; 0 starts at the first post.
    #[arg(long, default_value_t = 0)]
    after: u64,
    /// Maximum posts to show, 1 to 1000.
    #[arg(long, default_value_t = board::DEFAULT_PAGE)]
    limit: u32,
}

pub struct BoardMessages;

impl BoardMessages {
    async fn execute_typed(
        &self,
        arguments: BoardMessagesArgs,
        _stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        _cancellation: Cancellation,
    ) -> Result<BoardListing, CommandError> {
        board::validate_page_limit(arguments.limit)
            .map_err(|error| usage(BOARD_MESSAGES, error))?;
        let reader = load_reader(BOARD_MESSAGES, context).await?;
        let entries = board::read_posts(
            context.runtime(),
            context.session_id(),
            &reader,
            arguments.after,
            arguments.limit,
        )
        .await
        .map_err(|error| failure(BOARD_MESSAGES, error))?;
        Ok(BoardListing(entries))
    }
}

impl BashFunction for BoardMessages {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: BOARD_MESSAGES.into(),
            summary: "Show message board posts, oldest first".into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_bash_execute!(BoardMessagesArgs, BoardListing, execute_typed);
}

/// Board posts: a header line and the text for each, or with `--json` a list
/// of objects with id, sender, everyone, mentions, mentioned_you, text, and
/// timestamp.
pub(crate) struct BoardListing(pub(crate) Vec<BoardEntry>);

impl CommandOutput for BoardListing {
    const JSON: bool = true;

    fn render_text(&self) -> String {
        if self.0.is_empty() {
            return "No posts.".into();
        }
        let posts: Vec<_> = self.0.iter().map(render_entry).collect();
        posts.join("\n\n")
    }

    fn render_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}

/// `#12 alice 2026-12-16T10:00:00Z to everyone, bob (mentions you)`, then the text.
fn render_entry(entry: &BoardEntry) -> String {
    let mut header = format!("#{} {} {}", entry.id, entry.sender, entry.timestamp);
    let mut recipients = Vec::new();
    if entry.everyone {
        recipients.push("everyone");
    }
    recipients.extend(entry.mentions.iter().map(String::as_str));
    if !recipients.is_empty() {
        header.push_str(&format!(" to {}", recipients.join(", ")));
    }
    if entry.mentioned_you {
        header.push_str(" (mentions you)");
    }
    format!("{header}\n{}", entry.text)
}

pub(crate) async fn load_reader(
    command: &str,
    context: &BashFunctionContext,
) -> Result<psa_agents::Agent, CommandError> {
    context
        .load_agent()
        .await
        .map_err(|error| failure(command, format!("could not load the agent: {error}")))
}

/// A wrong argument value: exit code 2, as for usage errors.
pub(crate) fn usage(command: &str, message: impl std::fmt::Display) -> CommandError {
    CommandError::new(format!("{command}: {message}")).with_exit_code(2)
}

pub(crate) fn failure(command: &str, message: impl std::fmt::Display) -> CommandError {
    CommandError::new(format!("{command}: {message}"))
}
