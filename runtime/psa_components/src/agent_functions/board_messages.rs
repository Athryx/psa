//! `board_messages`: read the session message board.

use super::{AgentFunction, BashSurface, CodeModeSurface, FunctionError, StructuredOutput};
use crate::bundles::messaging::board::{self, BoardEntry};
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub struct BoardMessages;

#[derive(Deserialize, JsonSchema, clap::Args)]
#[serde(deny_unknown_fields)]
pub struct BoardMessagesInput {
    /// Return posts with IDs greater than this; 0 starts at the first post.
    #[serde(default)]
    #[arg(long, default_value_t = 0)]
    after: u64,
    /// Maximum posts to return, 1 to 1000.
    #[serde(default = "default_limit")]
    #[arg(long, default_value_t = board::DEFAULT_PAGE)]
    limit: u32,
}

fn default_limit() -> u32 {
    board::DEFAULT_PAGE
}

impl AgentFunction for BoardMessages {
    type Input = BoardMessagesInput;
    type Output = BoardListing;

    fn id(&self) -> ToolId {
        ToolId::BoardMessages
    }

    fn name(&self) -> &'static str {
        "board_messages"
    }

    fn description(&self) -> String {
        "Return message board posts with IDs greater than after, oldest first, each with id, sender, everyone, mentions (names), mentioned_you, text, and timestamp (RFC 3339).".into()
    }

    fn summary(&self) -> String {
        "Show message board posts, oldest first".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        input: BoardMessagesInput,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<BoardListing, FunctionError> {
        board::validate_page_limit(input.limit).map_err(FunctionError::invalid_value)?;
        let read = board::read_posts(
            context.runtime(),
            context.session().id,
            context.agent(),
            input.after,
            input.limit,
        );
        let entries = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            entries = read => entries?,
        };
        Ok(BoardListing(entries))
    }
}

impl CodeModeSurface for BoardMessages {}
impl BashSurface for BoardMessages {}

/// Board posts: a list of posts, or as text a header line and the text of each.
#[derive(Serialize, JsonSchema)]
#[serde(transparent)]
pub struct BoardListing(pub(crate) Vec<BoardEntry>);

impl StructuredOutput for BoardListing {
    fn render_text(&self) -> String {
        if self.0.is_empty() {
            return "No posts.".into();
        }
        let posts: Vec<_> = self.0.iter().map(render_entry).collect();
        posts.join("\n\n")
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
