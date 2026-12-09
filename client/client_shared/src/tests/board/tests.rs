use super::*;
use psa::api::AgentId;

fn post(id: u64, sender: &str, everyone: bool, mentions: &[&str], content: &str) -> BoardPost {
    BoardPost {
        session_id: SessionId(1),
        id,
        sender: AgentId(id),
        sender_name: sender.into(),
        everyone,
        mentions: mentions.iter().map(|name| name.to_string()).collect(),
        content: content.into(),
        timestamp: time::macros::datetime!(2026-12-05 14:03 UTC),
    }
}

#[test]
fn stream_and_page_posts_merge_in_order_without_duplicates() {
    let mut board = Board::default();
    board.merge_posts([post(3, "a", false, &[], "three")]);
    board.merge_posts([
        post(1, "a", false, &[], "one"),
        post(2, "a", false, &[], "two"),
        post(3, "a", false, &[], "three"),
    ]);
    let ids: Vec<_> = board.posts().iter().map(|post| post.id).collect();
    assert_eq!(ids, [1, 2, 3]);
}

#[test]
fn search_covers_text_sender_and_mentions() {
    let mut board = Board::default();
    board.merge_posts([
        post(1, "worker", false, &[], "Build passed"),
        post(2, "reviewer", false, &["Worker"], "ok"),
        post(3, "lead", true, &[], "standup"),
    ]);
    let ids = |query: &str| -> Vec<u64> { board.matching(query).iter().map(|p| p.id).collect() };
    assert_eq!(ids(""), [1, 2, 3]);
    assert_eq!(ids("BUILD"), [1]);
    assert_eq!(ids("worker"), [1, 2]);
    assert_eq!(ids("everyone"), [3]);
}

#[test]
fn headings_name_sender_mentions_and_minute() {
    assert_eq!(
        describe_post_heading(&post(12, "worker", true, &["reviewer"], "")),
        "#12 worker → @everyone, @reviewer · 2026-12-05 14:03"
    );
    assert_eq!(
        describe_post_heading(&post(2, "worker", false, &[], "")),
        "#2 worker · 2026-12-05 14:03"
    );
}
