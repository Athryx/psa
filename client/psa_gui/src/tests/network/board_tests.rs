use super::*;

fn post(id: u64) -> psa::api::BoardPost {
    serde_json::from_value(serde_json::json!({
        "session_id": 1,
        "id": id,
        "sender": 1,
        "sender_name": "worker",
        "everyone": false,
        "mentions": [],
        "content": format!("post {id}"),
        "timestamp": "2026-12-05T14:03:00Z",
    }))
    .unwrap()
}

#[test]
fn board_posts_reach_only_tracked_boards_of_their_session() {
    let mut state = Ui::new(DesktopSettings::default());
    let target = TranscriptTarget {
        session_id: SessionId(1),
        agent_id: AgentId(1),
    };
    let message = StreamMessage::BoardPosted { post: post(2) };
    assert!(!has_message_destination(
        &state,
        SessionId(1),
        &[target],
        &message
    ));

    state.boards.insert(SessionId(1), Default::default());
    assert!(has_message_destination(
        &state,
        SessionId(1),
        &[target],
        &message
    ));
    assert!(!has_message_destination(
        &state,
        SessionId(2),
        &[],
        &message
    ));

    apply_session_message(&mut state, SessionId(1), &[target], message);
    apply_session_message(
        &mut state,
        SessionId(1),
        &[target],
        StreamMessage::BoardPosted { post: post(1) },
    );
    let ids: Vec<_> = state.boards[&SessionId(1)]
        .posts()
        .iter()
        .map(|post| post.id)
        .collect();
    assert_eq!(ids, [1, 2]);
}
