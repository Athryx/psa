use super::*;
use psa::api::AgentId;

fn child(parent: AgentId, name: &str) -> NewAgent {
    NewAgent {
        subagent_parent_id: Some(parent),
        definition_id: psa::api::AgentDefinitionId(1),
        name: name.into(),
        interactive: false,
        hidden: false,
    }
}

#[tokio::test]
async fn ancestry_is_durable_distinct_from_fork_lineage_and_remapped_on_fork() {
    let (directory, db, session, root) = fixture().await;
    let mut cursor = db.write().await.unwrap();
    let worker = cursor
        .create_agent(session.id, child(root.id, "worker"))
        .await
        .unwrap();
    let nested = cursor
        .create_agent(session.id, child(worker.id, "nested"))
        .await
        .unwrap();
    assert_eq!(worker.subagent_parent_id, Some(root.id));
    assert_eq!(worker.forked_from, None);
    assert_eq!(
        cursor.list_agents(session.id).await.unwrap()[2].subagent_parent_id,
        Some(worker.id)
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
    let copy = |id| {
        fork.agents
            .iter()
            .find(|agent| agent.forked_from == Some(id))
            .unwrap()
    };
    assert_eq!(copy(root.id).subagent_parent_id, None);
    assert_eq!(copy(worker.id).subagent_parent_id, Some(copy(root.id).id));
    assert_eq!(copy(nested.id).subagent_parent_id, Some(copy(worker.id).id));
    assert_eq!(copy(worker.id).forked_from, Some(worker.id));
    let copied_nested = copy(nested.id).id;
    let copied_worker = copy(worker.id).id;
    cursor.commit().await.unwrap();
    db.close().await;

    let db = Database::open(directory.path().join("events.sqlite3"))
        .await
        .unwrap();
    let mut cursor = db.read().await.unwrap();
    assert_eq!(
        cursor
            .get_agent(nested.id)
            .await
            .unwrap()
            .subagent_parent_id,
        Some(worker.id)
    );
    assert_eq!(
        cursor
            .get_agent(copied_nested)
            .await
            .unwrap()
            .subagent_parent_id,
        Some(copied_worker)
    );
    cursor.close().await.unwrap();
    db.close().await;
}

#[tokio::test]
async fn child_creation_rejects_missing_cross_session_parents_and_duplicate_names() {
    let (_directory, db, session, root) = fixture().await;
    let mut cursor = db.write().await.unwrap();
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
    let other = fork.agents[0].id;
    assert!(
        cursor
            .create_agent(session.id, child(other, "cross-session"))
            .await
            .is_err()
    );
    assert!(
        cursor
            .create_agent(session.id, child(AgentId(u32::MAX.into()), "missing"))
            .await
            .is_err()
    );
    assert!(
        cursor
            .create_agent(session.id, child(root.id, "main"))
            .await
            .is_err()
    );
    assert_eq!(cursor.list_agents(session.id).await.unwrap().len(), 1);
    // Root names remain compatible with existing API behavior.
    let mut duplicate_root = child(root.id, "main");
    duplicate_root.subagent_parent_id = None;
    cursor
        .create_agent(session.id, duplicate_root)
        .await
        .unwrap();
    cursor.commit().await.unwrap();
}

#[tokio::test]
async fn concurrent_child_creation_reserves_names_in_the_creation_transaction() {
    let (_directory, db, session, root) = fixture().await;
    let create = || async {
        let mut cursor = db.write().await.unwrap();
        let result = cursor
            .create_agent(session.id, child(root.id, "worker"))
            .await;
        cursor.commit().await.unwrap();
        result
    };
    let (first, second) = tokio::join!(create(), create());
    assert_ne!(first.is_ok(), second.is_ok());
    let mut cursor = db.read().await.unwrap();
    assert_eq!(cursor.list_agents(session.id).await.unwrap().len(), 2);
    cursor.close().await.unwrap();
}

#[tokio::test]
async fn message_delivered_events_round_trip_through_the_database() {
    use psa::api::events::{AgentMessageLink, EventType, MessageDelivered};

    let (_dir, db, _session, agent) = super::fixture().await;
    let delivered = MessageDelivered {
        link: AgentMessageLink {
            request_id: "request-1".into(),
            sender: agent.id,
            sender_name: agent.name.clone(),
            recipient: psa::api::AgentId(99),
            recipient_name: "worker".into(),
        },
        tool_call_id: Some("call-1".into()),
        function_call_id: Some("fc_1".into()),
    };

    let mut cursor = db.write().await.unwrap();
    cursor
        .add_events(
            agent.id,
            &[crate::NewEvent::new(EventType::MessageDelivered(
                delivered.clone(),
            ))],
        )
        .await
        .unwrap();
    cursor.commit().await.unwrap();

    let mut cursor = db.read().await.unwrap();
    let stored: Vec<_> = cursor
        .load_all_events(agent.id)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.kind {
            EventType::MessageDelivered(delivered) => Some(delivered),
            _ => None,
        })
        .collect();
    assert_eq!(stored, vec![delivered]);
}
