//! A session's message board as clients show it: every post, oldest first,
//! loaded in pages and kept current by `BoardPosted` stream messages.

use psa::api::{BoardPost, BoardQuery, Client, ClientError, SessionId};

/// Posts requested per page; the server's largest page.
const BOARD_PAGE: u32 = 1000;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Board {
    posts: Vec<BoardPost>,
    /// Whether the first full load has finished.
    pub loaded: bool,
}

impl Board {
    pub fn posts(&self) -> &[BoardPost] {
        &self.posts
    }

    /// Merge posts from a page or the stream, keeping them ordered by ID
    /// without duplicates, so the two may arrive in either order.
    pub fn merge_posts(&mut self, posts: impl IntoIterator<Item = BoardPost>) {
        for post in posts {
            match self.posts.binary_search_by_key(&post.id, |known| known.id) {
                Ok(index) => self.posts[index] = post,
                Err(index) => self.posts.insert(index, post),
            }
        }
    }

    /// Posts whose text, sender, or mentions contain `query`, ignoring case.
    pub fn matching(&self, query: &str) -> Vec<&BoardPost> {
        let query = query.trim().to_lowercase();
        self.posts
            .iter()
            .filter(|post| query.is_empty() || post_matches(post, &query))
            .collect()
    }
}

fn post_matches(post: &BoardPost, query: &str) -> bool {
    post.content.to_lowercase().contains(query)
        || post.sender_name.to_lowercase().contains(query)
        || post
            .mentions
            .iter()
            .any(|name| name.to_lowercase().contains(query))
        || (post.everyone && "everyone".contains(query))
}

/// Load every post of a session's board, page by page.
pub async fn load_board_posts(
    client: &Client,
    session: SessionId,
) -> Result<Vec<BoardPost>, ClientError> {
    let mut posts = Vec::new();
    loop {
        let after = posts.last().map_or(0, |post: &BoardPost| post.id);
        let page = client
            .list_board_posts(
                session,
                &BoardQuery {
                    after,
                    limit: Some(BOARD_PAGE),
                },
            )
            .await?;
        let done = page.len() < BOARD_PAGE as usize;
        posts.extend(page);
        if done {
            return Ok(posts);
        }
    }
}

/// Who a post mentions, such as `@everyone, @reviewer`; empty for none.
pub fn describe_mentions(post: &BoardPost) -> String {
    let everyone = post.everyone.then_some("everyone");
    everyone
        .into_iter()
        .chain(post.mentions.iter().map(String::as_str))
        .map(|name| format!("@{name}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// When a post was made, to the minute in the server's offset, normally UTC.
pub fn describe_post_time(post: &BoardPost) -> String {
    let at = post.timestamp;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute()
    )
}

/// The line above a post's text, such as `#12 worker → @reviewer · 2026-12-05 14:03`.
pub fn describe_post_heading(post: &BoardPost) -> String {
    let time = describe_post_time(post);
    let mentions = describe_mentions(post);
    if mentions.is_empty() {
        format!("#{} {} · {time}", post.id, post.sender_name)
    } else {
        format!("#{} {} → {mentions} · {time}", post.id, post.sender_name)
    }
}

#[cfg(test)]
#[path = "tests/board/tests.rs"]
mod tests;
