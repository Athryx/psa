//! A session's message board: posts any agent with the MessageBoard bundle can
//! read, optionally delivered to mentioned agents.

use crate::api::{AgentId, SessionId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

/// One message posted to a session's board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardPost {
    /// Session whose board holds this post.
    pub session_id: SessionId,
    /// Post number, starting at 1 and increasing within the session. Forks keep
    /// the numbers of the posts they copy.
    pub id: u64,
    /// Posting agent.
    pub sender: AgentId,
    /// Posting agent's name captured when posting.
    pub sender_name: String,
    /// Whether the post mentioned every other agent on the board.
    pub everyone: bool,
    /// Names of the individually mentioned agents, as resolved when posting.
    pub mentions: Vec<String>,
    /// Post text.
    pub content: String,
    /// When the post was made, serialized in RFC 3339 format.
    #[serde(with = "time::serde::rfc3339")]
    pub timestamp: OffsetDateTime,
}

/// Query for a page of board posts, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardQuery {
    /// Return posts with IDs greater than this. Defaults to 0, the start.
    #[serde(default)]
    pub after: u64,
    /// Maximum posts to return, 1 to 1000; the server defaults to 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}
