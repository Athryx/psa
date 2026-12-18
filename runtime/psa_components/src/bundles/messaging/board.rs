//! Message board operations shared by the board's tool, its CodeMode
//! functions, and its bash functions. Each surface parses its own arguments
//! and formats the results; reading, posting, and delivery live here.

use super::SessionMessaging;
use crate::prompts;
use psa::api::{
    AgentDefinitionId, AgentId, BoardPost, BundleId, SessionId, events::AgentMessageLink,
};
use psa_agents::{Agent, runtime_handle::RuntimeHandle};
use psa_store::{MAX_BOARD_PAGE, MAX_BOARD_POST_BYTES, NewBoardPost};
use serde::Serialize;
use std::collections::HashMap;
use time::format_description::well_known::Rfc3339;

/// Posts returned by one read when the caller names no limit.
pub(crate) const DEFAULT_PAGE: u32 = 200;

/// Mention that delivers a post to every other agent on the board.
const EVERYONE: &str = "everyone";

/// One post as an agent reads it.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub(crate) struct BoardEntry {
    pub(crate) id: u64,
    pub(crate) sender: String,
    pub(crate) everyone: bool,
    /// Individually mentioned agent names.
    pub(crate) mentions: Vec<String>,
    /// The post mentions the reader, by name or as everyone, and is not theirs.
    pub(crate) mentioned_you: bool,
    pub(crate) text: String,
    /// RFC 3339.
    pub(crate) timestamp: String,
}

/// Posts read as new, and the cursor to save once the reader has them.
pub(crate) struct NewPosts {
    /// Posts by other agents.
    pub(crate) entries: Vec<BoardEntry>,
    /// The newest post read, including the reader's own; `None` when nothing
    /// was read.
    pub(crate) cursor: Option<u64>,
}

pub(crate) fn validate_page_limit(limit: u32) -> Result<(), String> {
    if limit == 0 || limit > MAX_BOARD_PAGE {
        return Err(format!("limit must be between 1 and {MAX_BOARD_PAGE}"));
    }
    Ok(())
}

/// Posts with IDs greater than `after`, oldest first.
pub(crate) async fn read_posts(
    runtime: &RuntimeHandle,
    session: SessionId,
    reader: &Agent,
    after: u64,
    limit: u32,
) -> Result<Vec<BoardEntry>, String> {
    let posts = runtime
        .load_board_posts(session, after, limit)
        .await
        .map_err(|error| format!("Could not read the board: {error}"))?;
    posts.iter().map(|post| build_entry(post, reader)).collect()
}

/// Posts after the reader's `cursor`, without the reader's own posts.
pub(crate) async fn read_new_posts(
    runtime: &RuntimeHandle,
    session: SessionId,
    reader: &Agent,
    cursor: u64,
    limit: u32,
) -> Result<NewPosts, String> {
    let posts = runtime
        .load_board_posts(session, cursor, limit)
        .await
        .map_err(|error| format!("Could not read the board: {error}"))?;
    let entries = posts
        .iter()
        .filter(|post| post.sender != reader.id)
        .map(|post| build_entry(post, reader))
        .collect::<Result<_, _>>()?;
    Ok(NewPosts {
        entries,
        cursor: posts.last().map(|post| post.id),
    })
}

fn build_entry(post: &BoardPost, reader: &Agent) -> Result<BoardEntry, String> {
    let timestamp = post
        .timestamp
        .format(&Rfc3339)
        .map_err(|error| error.to_string())?;
    let mentioned_you =
        post.sender != reader.id && (post.everyone || post.mentions.contains(&reader.name));
    Ok(BoardEntry {
        id: post.id,
        sender: post.sender_name.clone(),
        everyone: post.everyone,
        mentions: post.mentions.clone(),
        mentioned_you,
        text: post.content.clone(),
        timestamp,
    })
}

/// Who a post mentions, resolved against the session's agents.
struct Mentions<'a> {
    everyone: bool,
    /// Individually mentioned names, deduplicated in the order given.
    names: Vec<String>,
    /// Agents to deliver to, without duplicates or the poster.
    recipients: Vec<&'a Agent>,
}

/// Post `message` and deliver it to the agents it mentions. Returns a report
/// of what was posted and delivered, and the delivered messages.
pub(crate) async fn post_message(
    messaging: &SessionMessaging,
    runtime: &RuntimeHandle,
    session: SessionId,
    poster: &Agent,
    message: &str,
    mentions: &[String],
) -> Result<(String, Vec<AgentMessageLink>), String> {
    messaging.require_session(session)?;
    if message.trim().is_empty() {
        return Err("message must be nonempty".into());
    }
    if message.len() > MAX_BOARD_POST_BYTES {
        return Err(format!(
            "message exceeds {} KiB",
            MAX_BOARD_POST_BYTES / 1024
        ));
    }

    let _guard = messaging.begin_operation()?;
    let agents = runtime
        .list_agents(session)
        .await
        .map_err(|error| error.to_string())?;
    let mentions = resolve_mentions(runtime, poster.id, &agents, mentions).await?;

    let post = runtime
        .add_board_post(NewBoardPost {
            session_id: session,
            sender: poster.id,
            everyone: mentions.everyone,
            mentions: mentions.names.clone(),
            content: message.to_owned(),
        })
        .await
        .map_err(|error| error.to_string())?;

    let mut delivered = Vec::new();
    let mut links = Vec::new();
    let mut failed = Vec::new();
    for recipient in &mentions.recipients {
        let header = if mentions.everyone {
            format!("[Board post #{}, mentioning everyone]\n", post.id)
        } else {
            format!("[Board post #{}, mentioning you]\n", post.id)
        };
        let sent = runtime
            .send_subagent_message(
                session,
                recipient,
                poster,
                prompts::text(format!("{header}{message}")),
            )
            .await;
        match sent {
            Ok(link) => {
                messaging.note_delivery(recipient.id);
                links.push(link);
                delivered.push(recipient.name.as_str());
            }
            Err(error) => failed.push(format!("{}: {error}", recipient.name)),
        }
    }

    let mut report = format!("Posted #{} to the board.", post.id);
    if !delivered.is_empty() {
        report.push_str(&format!(" Delivered to {}.", delivered.join(", ")));
    }
    if mentions.everyone && mentions.recipients.is_empty() {
        report.push_str(" No other agent is on the board yet.");
    }
    if !failed.is_empty() {
        report.push_str(&format!(" Could not deliver to {}.", failed.join("; ")));
    }
    Ok((report, links))
}

/// Resolve every mention before anything is posted, so one bad name posts nothing.
async fn resolve_mentions<'a>(
    runtime: &RuntimeHandle,
    caller: AgentId,
    agents: &'a [Agent],
    mentions: &[String],
) -> Result<Mentions<'a>, String> {
    let mut resolved = Mentions {
        everyone: false,
        names: Vec::new(),
        recipients: Vec::new(),
    };
    for name in mentions {
        if name == EVERYONE {
            resolved.everyone = true;
            continue;
        }
        let agent = crate::tools::messaging::find_agent_by_name(agents, caller, name)?;
        if !resolved.names.contains(name) {
            resolved.names.push(name.clone());
            resolved.recipients.push(agent);
        }
    }
    if !resolved.everyone {
        return Ok(resolved);
    }

    let mut on_board: HashMap<AgentDefinitionId, bool> = HashMap::new();
    for agent in agents {
        if agent.id == caller
            || agent.hidden
            || resolved.recipients.iter().any(|known| known.id == agent.id)
        {
            continue;
        }
        let has_board = match on_board.get(&agent.definition_id) {
            Some(has_board) => *has_board,
            None => {
                let definition = runtime
                    .get_agent_definition(agent.definition_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let has_board = definition
                    .bundles
                    .iter()
                    .any(|bundle| bundle.id() == BundleId::MessageBoard);
                on_board.insert(agent.definition_id, has_board);
                has_board
            }
        };
        if has_board {
            resolved.recipients.push(agent);
        }
    }
    Ok(resolved)
}
