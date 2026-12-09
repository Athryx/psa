use super::*;
use crate::{MAX_BOARD_POST_BYTES, NewBoardPost};

fn post(session: crate::SessionId, sender: psa::api::AgentId, content: &str) -> NewBoardPost {
    NewBoardPost {
        session_id: session,
        sender,
        everyone: false,
        mentions: vec!["worker".into()],
        content: content.into(),
    }
}

#[tokio::test]
async fn posts_are_numbered_per_session_and_paged_oldest_first() {
    let (_directory, db, session, root) = fixture().await;
    let mut cursor = db.write().await.unwrap();
    let first = cursor
        .add_board_post(post(session.id, root.id, "one"))
        .await
        .unwrap();
    let second = cursor
        .add_board_post(NewBoardPost {
            everyone: true,
            mentions: vec![],
            ..post(session.id, root.id, "two")
        })
        .await
        .unwrap();
    assert_eq!((first.id, second.id), (1, 2));
    assert_eq!(first.sender_name, "main");
    cursor.commit().await.unwrap();

    let mut cursor = db.read().await.unwrap();
    let all = cursor.load_board_posts(session.id, 0, 10).await.unwrap();
    assert_eq!(all, vec![first.clone(), second.clone()]);
    assert_eq!(
        cursor.load_board_posts(session.id, 1, 10).await.unwrap(),
        vec![second]
    );
    assert_eq!(
        cursor.load_board_posts(session.id, 0, 1).await.unwrap(),
        vec![first]
    );
    assert!(cursor.load_board_posts(session.id, 0, 0).await.is_err());
    cursor.close().await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn rejects_oversized_posts_and_senders_from_other_sessions() {
    let (_directory, db, session, root) = fixture().await;
    let mut cursor = db.write().await.unwrap();
    let oversized = "x".repeat(MAX_BOARD_POST_BYTES + 1);
    assert!(
        cursor
            .add_board_post(post(session.id, root.id, &oversized))
            .await
            .is_err()
    );
    let fork = cursor
        .fork_session(
            session.id,
            SessionFork {
                point: ForkPoint::Head,
                metadata: Default::default(),
            },
        )
        .await
        .unwrap();
    assert!(
        cursor
            .add_board_post(post(fork.session.id, root.id, "wrong session"))
            .await
            .is_err()
    );
    cursor.rollback().await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn forks_copy_earlier_posts_with_remapped_senders_and_number_independently() {
    let (_directory, db, session, root) = fixture().await;
    let mut cursor = db.write().await.unwrap();
    cursor
        .add_board_post(post(session.id, root.id, "before fork"))
        .await
        .unwrap();
    let fork = cursor
        .fork_session(
            session.id,
            SessionFork {
                point: ForkPoint::Head,
                metadata: Default::default(),
            },
        )
        .await
        .unwrap();
    cursor
        .add_board_post(post(session.id, root.id, "source only"))
        .await
        .unwrap();
    let copied_root = fork.agents[0].id;
    let fork_post = cursor
        .add_board_post(post(fork.session.id, copied_root, "fork only"))
        .await
        .unwrap();
    assert_eq!(fork_post.id, 2);

    let posts = cursor
        .load_board_posts(fork.session.id, 0, 10)
        .await
        .unwrap();
    let summary: Vec<_> = posts
        .iter()
        .map(|post| (post.id, post.sender, post.content.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (1, copied_root, "before fork"),
            (2, copied_root, "fork only")
        ]
    );
    assert_eq!(posts[0].session_id, fork.session.id);
    assert_eq!(
        cursor.load_board_posts(session.id, 0, 10).await.unwrap()[1].content,
        "source only"
    );
    cursor.commit().await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn board_cursors_attach_to_tool_results_and_follow_fork_lineage() {
    use crate::{EventBatchItem, PrivateEvent, PrivateEventKind};
    let (_directory, db, session, root) = fixture().await;
    let result = |id: &str| {
        NewEvent::new(EventType::ToolResult(ToolResult {
            delivery: None,
            call_id: id.into(),
            content: vec![],
            error: false,
            metadata: Default::default(),
        }))
    };
    let mut cursor = db.write().await.unwrap();
    assert_eq!(
        cursor
            .load_latest_private_event(root.id, None, PrivateEventKind::BoardCursor)
            .await
            .unwrap(),
        None
    );
    cursor
        .add_event_batch(
            root.id,
            &[
                EventBatchItem::Public(result("first")),
                EventBatchItem::Private(PrivateEvent::BoardCursor(3)),
            ],
        )
        .await
        .unwrap();
    let fork = cursor
        .fork_session(
            session.id,
            SessionFork {
                point: ForkPoint::Head,
                metadata: Default::default(),
            },
        )
        .await
        .unwrap();
    cursor
        .add_event_batch(
            root.id,
            &[
                EventBatchItem::Public(result("second")),
                EventBatchItem::Private(PrivateEvent::BoardCursor(7)),
            ],
        )
        .await
        .unwrap();

    for (agent, expected) in [(root.id, 7), (fork.agents[0].id, 3)] {
        let event = cursor
            .load_latest_private_event(agent, None, PrivateEventKind::BoardCursor)
            .await
            .unwrap();
        assert!(matches!(event, Some(PrivateEvent::BoardCursor(post)) if post == expected));
    }
    cursor.rollback().await.unwrap();
    db.close().await;
}
