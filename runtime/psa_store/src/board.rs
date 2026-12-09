//! Session message boards: numbered posts any agent in the session can read.

use super::{
    DbError, ReadCursor, WriteCursor,
    agents::get_agent,
    schema::{decode_integer, decode_time, encode_integer, now_us},
    sessions::get_session,
};
use psa::api::{AgentId, BoardPost, SessionId};
use sqlx::{Acquire, SqliteConnection};
use std::collections::HashMap;

/// Largest accepted post text.
pub const MAX_BOARD_POST_BYTES: usize = 64 * 1024;

/// Largest page of posts one query returns.
pub const MAX_BOARD_PAGE: u32 = 1000;

/// A post to add; the store numbers it and records the sender's current name.
#[derive(Debug, Clone)]
pub struct NewBoardPost {
    pub session_id: SessionId,
    pub sender: AgentId,
    pub everyone: bool,
    pub mentions: Vec<String>,
    pub content: String,
}

struct BoardPostRow {
    session_id: i64,
    post_id: i64,
    sender_id: i64,
    sender_name: String,
    everyone: i64,
    mentions: String,
    content: String,
    created_at_us: i64,
}

impl TryFrom<BoardPostRow> for BoardPost {
    type Error = DbError;

    fn try_from(row: BoardPostRow) -> Result<Self, DbError> {
        Ok(BoardPost {
            session_id: SessionId(decode_integer(row.session_id)?),
            id: decode_integer(row.post_id)?,
            sender: AgentId(decode_integer(row.sender_id)?),
            sender_name: row.sender_name,
            everyone: row.everyone != 0,
            mentions: serde_json::from_str(&row.mentions)?,
            content: row.content,
            timestamp: decode_time(row.created_at_us)?,
        })
    }
}

impl WriteCursor {
    pub async fn add_board_post(&mut self, new: NewBoardPost) -> Result<BoardPost, DbError> {
        if new.content.len() > MAX_BOARD_POST_BYTES {
            return Err(DbError::InvalidInput(format!(
                "board post exceeds {} KiB",
                MAX_BOARD_POST_BYTES / 1024
            )));
        }
        let mut savepoint = self.transaction.begin().await?;
        let session = get_session(&mut savepoint, new.session_id).await?;
        let sender = get_agent(&mut savepoint, new.sender).await?;
        if sender.session_id != session.id {
            return Err(DbError::InvalidInput(
                "board post sender must belong to the session".into(),
            ));
        }

        let session_id = encode_integer(session.id.0)?;
        let last: Option<i64> = sqlx::query_scalar!(
            "SELECT MAX(post_id) FROM board_posts WHERE session_id = ?",
            session_id
        )
        .fetch_one(&mut *savepoint)
        .await?;
        let post_id = last
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| DbError::InvalidInput("board post number exhausted".into()))?;
        let position = encode_integer(session.next_position - 1)?;
        let sender_id = encode_integer(sender.id.0)?;
        let everyone = i64::from(new.everyone);
        let mentions = serde_json::to_string(&new.mentions)?;
        let now = now_us()?;
        sqlx::query!(
            "INSERT INTO board_posts (session_id, post_id, position, sender_id, sender_name, everyone, mentions, content, created_at_us) VALUES (?,?,?,?,?,?,?,?,?)",
            session_id,
            post_id,
            position,
            sender_id,
            sender.name,
            everyone,
            mentions,
            new.content,
            now
        )
        .execute(&mut *savepoint)
        .await?;

        savepoint.commit().await?;
        Ok(BoardPost {
            session_id: session.id,
            id: decode_integer(post_id)?,
            sender: sender.id,
            sender_name: sender.name,
            everyone: new.everyone,
            mentions: new.mentions,
            content: new.content,
            timestamp: decode_time(now)?,
        })
    }
}

impl ReadCursor {
    /// Posts with IDs greater than `after`, oldest first.
    pub async fn load_board_posts(
        &mut self,
        session: SessionId,
        after: u64,
        limit: u32,
    ) -> Result<Vec<BoardPost>, DbError> {
        if limit == 0 || limit > MAX_BOARD_PAGE {
            return Err(DbError::InvalidInput(format!(
                "board page size must be between 1 and {MAX_BOARD_PAGE}"
            )));
        }
        get_session(self.connection(), session).await?;
        let session_id = encode_integer(session.0)?;
        let after = encode_integer(after)?;
        let limit = i64::from(limit);
        let rows = sqlx::query_as!(
            BoardPostRow,
            "SELECT session_id, post_id, sender_id, sender_name, everyone, mentions, content, created_at_us
             FROM board_posts WHERE session_id = ? AND post_id > ?
             ORDER BY post_id LIMIT ?",
            session_id,
            after,
            limit
        )
        .fetch_all(self.connection())
        .await?;
        rows.into_iter().map(BoardPost::try_from).collect()
    }
}

/// Copy the posts made up to `position` into a forked session, keeping their
/// numbers and pointing senders at the copied agents.
pub(super) async fn copy_board_posts(
    conn: &mut SqliteConnection,
    source: SessionId,
    fork: SessionId,
    position: u64,
    copied_agents: &HashMap<AgentId, AgentId>,
) -> Result<(), DbError> {
    let source_id = encode_integer(source.0)?;
    let position = encode_integer(position)?;
    let posts = sqlx::query!(
        "SELECT post_id, position, sender_id FROM board_posts WHERE session_id = ? AND position <= ? ORDER BY post_id",
        source_id,
        position
    )
    .fetch_all(&mut *conn)
    .await?;

    let fork_id = encode_integer(fork.0)?;
    for post in posts {
        // A sender existed when it posted, so it was created at or before the
        // fork position and was copied.
        let sender = copied_agents
            .get(&AgentId(decode_integer(post.sender_id)?))
            .ok_or_else(|| DbError::Corrupt("board post sender was not forked".into()))?;
        let sender_id = encode_integer(sender.0)?;
        sqlx::query!(
            "INSERT INTO board_posts (session_id, post_id, position, sender_id, sender_name, everyone, mentions, content, created_at_us)
             SELECT ?, post_id, position, ?, sender_name, everyone, mentions, content, created_at_us
             FROM board_posts WHERE session_id = ? AND post_id = ?",
            fork_id,
            sender_id,
            source_id,
            post.post_id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}
