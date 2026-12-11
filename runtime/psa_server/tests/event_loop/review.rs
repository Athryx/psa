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

async fn create_reviewed_agent(harness: &Harness, max_rejections: u32) -> wire::Agent {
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
                interactive: true,
                hidden: false,
            },
        )
        .await
        .unwrap();
    harness.wait_stopped(session.id).await;
    agent
}

async fn send_goal(harness: &Harness, agent: &wire::Agent, command: wire::GoalCommand) -> String {
    let result = harness
        .client
        .send_command(
            agent.session_id,
            agent.id,
            wire::CommandDelivery::Queue,
            wire::AgentCommand::Goal(command),
        )
        .await
        .unwrap();
    assert_eq!(result.outcome, wire::CommandOutcome::Succeeded);
    result.output.unwrap_or_default()
}

fn tool_names(request: &Value) -> Vec<String> {
    let mut names: Vec<String> = request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn reviewer_names(harness: &Harness, session: wire::SessionId) -> Vec<String> {
    let mut names: Vec<String> = harness
        .client
        .list_agents(session)
        .await
        .unwrap()
        .into_iter()
        .filter(|agent| agent.hidden)
        .map(|agent| agent.name)
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn without_a_goal_replies_settle_without_review() {
    let mut harness = Harness::start(vec![Script::Text]).await;
    let agent = create_reviewed_agent(&harness, 3).await;
    harness
        .client
        .submit_request(agent.session_id, agent.id, &message(MessageDelivery::Queue))
        .await
        .unwrap();
    harness.wait_stopped(agent.session_id).await;

    let request = harness.requests.recv().await.unwrap();
    assert!(tool_names(&request).is_empty());
    let result = harness
        .client
        .get_last_result_as::<String>(agent.session_id, agent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.value, "hello");
    assert!(reviewer_names(&harness, agent.session_id).await.is_empty());
    harness.close().await;
}

#[tokio::test]
async fn goal_rejection_returns_feedback_and_approval_completes_the_goal() {
    let mut harness = Harness::start(vec![Script::Text, REJECT, Script::Text, APPROVE]).await;
    let agent = create_reviewed_agent(&harness, 3).await;
    let output = send_goal(
        &harness,
        &agent,
        wire::GoalCommand::Set {
            goal: "Add the tests".into(),
        },
    )
    .await;
    assert_eq!(output, "Goal running: Add the tests");

    let first = harness.requests.recv().await.unwrap().to_string();
    assert!(first.contains("a reviewer will check your work"), "{first}");
    assert!(!first.contains("set_goal_status"));
    let review = harness.requests.recv().await.unwrap();
    let rendered = review.to_string();
    assert!(rendered.contains("You are a reviewer agent"));
    assert!(rendered.contains("Check that tests exist."));
    assert!(rendered.contains("<goal>\\nAdd the tests\\n</goal>"));
    assert!(rendered.contains("<final_reply>\\nhello\\n</final_reply>"));
    assert_eq!(
        tool_names(&review),
        ["find", "grep", "ls", "read", "record_result"]
    );

    let retry = harness.requests.recv().await.unwrap().to_string();
    assert!(retry.contains("Reviewer feedback"));
    assert!(retry.contains("The tests are missing."));
    let second_review = harness.requests.recv().await.unwrap().to_string();
    assert!(second_review.contains("<earlier_feedback>"));
    harness.wait_stopped(agent.session_id).await;

    let worker = harness
        .client
        .get_agent(agent.session_id, agent.id)
        .await
        .unwrap();
    assert_eq!(worker.state, AgentState::Idle);
    let result = harness
        .client
        .get_last_result_as::<String>(agent.session_id, agent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.value, "hello");
    assert_eq!(
        send_goal(&harness, &agent, wire::GoalCommand::Show).await,
        "No current goal."
    );
    assert_eq!(
        reviewer_names(&harness, agent.session_id).await,
        ["_internal_worker_review1", "_internal_worker_review2"]
    );
    harness.close().await;
}

#[tokio::test]
async fn exhausted_rejections_block_the_goal_until_resumed() {
    let mut harness = Harness::start(vec![Script::Text, REJECT]).await;
    let agent = create_reviewed_agent(&harness, 0).await;
    send_goal(
        &harness,
        &agent,
        wire::GoalCommand::Set {
            goal: "Add the tests".into(),
        },
    )
    .await;
    harness.requests.recv().await.unwrap();
    harness.requests.recv().await.unwrap();
    harness.wait_stopped(agent.session_id).await;

    let worker = harness
        .client
        .get_agent(agent.session_id, agent.id)
        .await
        .unwrap();
    assert_eq!(worker.state, AgentState::Idle);
    let shown = send_goal(&harness, &agent, wire::GoalCommand::Show).await;
    assert!(
        shown.starts_with("Goal blocked: Add the tests (The reviewer rejected the work 1 time."),
        "{shown}"
    );
    assert!(shown.contains("The tests are missing."));
    harness.close().await;
}
