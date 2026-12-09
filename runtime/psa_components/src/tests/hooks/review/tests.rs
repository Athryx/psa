use super::*;
use llm_api::providers::{Effort, Model, ProviderType};
use psa::api::{AgentId, events::Message};
use serde_json::json;
use time::OffsetDateTime;

fn event(id: u64, kind: EventType) -> Event {
    Event {
        id: EventId(id),
        source_agent_id: AgentId(1),
        timestamp: OffsetDateTime::UNIX_EPOCH,
        kind,
    }
}

fn status(id: u64, state: AgentState) -> Event {
    event(
        id,
        EventType::StatusChange(StatusChange {
            new_status: state,
            reason: None,
        }),
    )
}

fn marker(id: u64, run_start: u64, inference: u64, verdict: Option<Verdict>) -> Event {
    let NewEvent { kind, .. } = ReviewMarker {
        namespace: MARKER_NAMESPACE.into(),
        version: MARKER_VERSION,
        run_start: EventId(run_start),
        inference_start: EventId(inference),
        verdict,
        feedback: verdict.map(|_| format!("feedback {id}")),
    }
    .into_event(false);
    event(id, kind)
}

fn text(id: u64, message_type: MessageType, content: &str) -> Event {
    event(id, EventType::Message(Message::text(message_type, content)))
}

#[test]
fn reviewer_models_resolve_fixed_effort_against_the_reviewed_agent() {
    let model = Model::new(ProviderType::Openrouter, "vendor/model").unwrap();
    let parent = AgentModel::Fixed {
        model: model.clone(),
        effort: AgentEffort::Fixed(Effort::Low),
    };
    assert_eq!(
        resolve_model(&ModelSelection::Global, &parent),
        AgentModel::Global
    );
    assert_eq!(resolve_model(&ModelSelection::Parent, &parent), parent);
    for (effort, expected) in [
        (
            EffortSelection::Fixed(Effort::High),
            AgentEffort::Fixed(Effort::High),
        ),
        (EffortSelection::Parent, AgentEffort::Fixed(Effort::Low)),
        (EffortSelection::Global, AgentEffort::Global),
    ] {
        let selection = ModelSelection::Fixed {
            model: model.clone(),
            effort,
        };
        assert_eq!(
            resolve_model(&selection, &parent),
            AgentModel::Fixed {
                model: model.clone(),
                effort: expected,
            }
        );
    }
}

#[test]
fn run_history_counts_rejections_of_the_current_run_only() {
    let events = [
        status(1, AgentState::Running),
        marker(2, 1, 1, Some(Verdict::Rejected)),
        status(3, AgentState::Idle),
        status(4, AgentState::Running),
        marker(6, 4, 5, Some(Verdict::Rejected)),
        // Steering during a run does not start a new one.
        status(7, AgentState::Running),
        marker(9, 4, 8, None),
        marker(11, 4, 10, Some(Verdict::Rejected)),
    ];
    let history = RunHistory::replay(&events);
    assert_eq!(history.run_start, Some(EventId(4)));
    assert_eq!(history.rejections, 2);
    assert_eq!(history.reviewed, [EventId(5), EventId(8), EventId(10)]);
    assert_eq!(history.feedback, ["feedback 6", "feedback 11"]);

    let mut resumed = events.to_vec();
    resumed.push(status(12, AgentState::Interrupted));
    resumed.push(status(13, AgentState::Running));
    let history = RunHistory::replay(&resumed);
    assert_eq!(history.run_start, Some(EventId(13)));
    assert_eq!(history.rejections, 0);
}

#[test]
fn the_request_is_the_human_and_agent_messages_since_the_last_result() {
    let events = [
        text(1, MessageType::Human, "old task"),
        event(2, EventType::Result(AgentResult::Text("done".into()))),
        text(3, MessageType::System, "system"),
        text(4, MessageType::Human, "new task"),
        text(5, MessageType::Agent, "working"),
        text(6, MessageType::Subagent, "more detail"),
        text(7, MessageType::Harness, "reminder"),
    ];
    assert_eq!(collect_request(&events), "new task\n\nmore detail");
}

#[test]
fn review_messages_include_request_reply_and_earlier_feedback() {
    let message = build_review_message("do it", "", &[]);
    assert!(message.contains("<request>\ndo it\n</request>"));
    assert!(message.contains("(the agent's final reply was empty)"));
    assert!(!message.contains("earlier_feedback"));

    let message = build_review_message("", "done", &["add tests".into(), "fix lint".into()]);
    assert!(message.contains("(no request text was found)"));
    assert!(message.contains("<earlier_feedback>\n1. add tests\n2. fix lint\n</earlier_feedback>"));
}

#[test]
fn verdicts_require_the_recorded_json_shape() {
    let verdict = parse_verdict(AgentResult::Json(
        json!({"verdict": "approved", "feedback": "ok"}),
    ))
    .unwrap();
    assert_eq!(verdict.verdict, Verdict::Approved);
    for invalid in [
        AgentResult::Text("approved".into()),
        AgentResult::Json(json!({"verdict": "maybe", "feedback": "?"})),
        AgentResult::Json(json!({"verdict": "rejected"})),
    ] {
        assert!(parse_verdict(invalid).is_err());
    }
}

#[test]
fn reviewer_definitions_are_read_only_typed_result_agents() {
    let definition = build_reviewer_definition(AgentModel::Global, Some("  Run the tests. "));
    crate::bundles::validate_completion_config(&definition.bundles).unwrap();
    assert!(definition.bundles.contains(&BundleConfig::FileTools {
        read_only: true,
        search: true
    }));
    let prompt = definition
        .bundles
        .iter()
        .find_map(|bundle| match bundle {
            BundleConfig::ExtraSystemPrompt { prompt } => Some(prompt.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(prompt.starts_with("You are a reviewer agent."));
    assert!(prompt.ends_with("Additional review instructions:\nRun the tests."));

    let definition = build_reviewer_definition(AgentModel::Global, Some(" "));
    assert!(!format!("{:?}", definition.bundles).contains("Additional review instructions"));
}
