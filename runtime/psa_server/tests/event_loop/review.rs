use super::*;
use wire::BundleConfig;

const REJECT: Script = Script::Calls(&[(
    "reject",
    "record_result",
    r#"{"verdict":"rejected","feedback":"The tests are missing."}"#,
)]);
const APPROVE: Script = Script::Calls(&[(
    "approve",
    "record_result",
    r#"{"verdict":"approved","feedback":"Verified."}"#,
)]);

async fn create_reviewed_agent(
    harness: &Harness,
    max_rejections: u32,
) -> (wire::Session, wire::Agent) {
    let config = wire::AgentConfig {
        bundles: vec![
            startup(),
            BundleConfig::Review {
                model: wire::ModelSelection::Global,
                prompt: Some("Check that tests exist.".into()),
                max_rejections,
            },
        ],
        ..agent_config("reviewed")
    };
    let config_id = harness.upsert_config(config).await.config_id;
    let session = harness
        .client
        .create_session(&wire::CreateSession {
            decision_model: None,
            name: "review".into(),
            working_directory: "/work".into(),
            probe_id: support::probe_metadata().id,
            project_id: None,
            model_config: Some(model()),
        })
        .await
        .unwrap();
    let agent = harness
        .client
        .create_agent(
            session.id,
            &wire::CreateAgent {
                config_id,
                name: "worker".into(),
                model: None,
                subagent_parent_id: None,
                interactive: false,
                hidden: false,
            },
        )
        .await
        .unwrap();
    harness.wait_stopped(session.id).await;
    harness
        .client
        .submit_request(session.id, agent.id, &message(MessageDelivery::Queue))
        .await
        .unwrap();
    harness.wait_stopped(session.id).await;
    (session, agent)
}

fn tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn reviewer_rejection_returns_feedback_and_approval_settles_the_reply() {
    let mut harness = Harness::start(vec![Script::Text, REJECT, Script::Text, APPROVE]).await;
    let (session, agent) = create_reviewed_agent(&harness, 3).await;

    harness.requests.recv().await.unwrap();
    let review = harness.requests.recv().await.unwrap();
    let rendered = review.to_string();
    assert!(rendered.contains("You are a reviewer agent"));
    assert!(rendered.contains("Check that tests exist."));
    assert!(rendered.contains("<request>\\ntest input\\n</request>"));
    assert!(rendered.contains("<final_reply>\\nhello\\n</final_reply>"));
    let mut tools = tool_names(&review);
    tools.sort();
    assert_eq!(tools, ["find", "grep", "ls", "read", "record_result"]);

    let retry = harness.requests.recv().await.unwrap().to_string();
    assert!(retry.contains("Reviewer feedback"));
    assert!(retry.contains("The tests are missing."));
    let second_review = harness.requests.recv().await.unwrap().to_string();
    assert!(second_review.contains("<earlier_feedback>"));

    let worker = harness
        .client
        .get_agent(session.id, agent.id)
        .await
        .unwrap();
    assert_eq!(worker.state, AgentState::Idle);
    let result = harness
        .client
        .get_last_result_as::<String>(session.id, agent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.value, "hello");

    let agents = harness.client.list_agents(session.id).await.unwrap();
    for count in 1..=2 {
        let reviewer = agents
            .iter()
            .find(|agent| agent.name == format!("_internal_worker_review{count}"))
            .unwrap();
        assert!(reviewer.hidden);
        assert_eq!(reviewer.state, AgentState::Idle);
    }
    harness.close().await;
}

#[tokio::test]
async fn exhausted_rejections_interrupt_without_a_result() {
    let mut harness = Harness::start(vec![Script::Text, REJECT]).await;
    let (session, agent) = create_reviewed_agent(&harness, 0).await;
    harness.requests.recv().await.unwrap();
    harness.requests.recv().await.unwrap();

    let worker = harness
        .client
        .get_agent(session.id, agent.id)
        .await
        .unwrap();
    assert_eq!(worker.state, AgentState::Interrupted);
    assert!(
        harness
            .client
            .get_last_result(session.id, agent.id)
            .await
            .unwrap()
            .is_none()
    );
    harness.close().await;
}
