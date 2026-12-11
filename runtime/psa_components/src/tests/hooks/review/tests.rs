use super::*;
use llm_api::providers::{Effort, Model, ProviderType};
use psa::api::AgentId;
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

fn marker(id: u64, generation: u64, inference: u64, verdict: Option<Verdict>) -> Event {
    let NewEvent { kind, .. } = ReviewMarker {
        namespace: MARKER_NAMESPACE.into(),
        version: MARKER_VERSION,
        generation,
        inference_start: EventId(inference),
        verdict,
        feedback: verdict.map(|_| format!("feedback {id}")),
    }
    .into_event(false);
    event(id, kind)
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
fn review_history_counts_rejections_of_the_current_goal_generation_only() {
    let events = [
        marker(2, 1, 1, Some(Verdict::Rejected)),
        marker(4, 2, 3, Some(Verdict::Rejected)),
        marker(6, 2, 5, None),
        marker(8, 2, 7, Some(Verdict::Rejected)),
        event(
            9,
            EventType::Log(Log {
                error: false,
                message: "unrelated".into(),
            }),
        ),
    ];
    let history = ReviewHistory::replay(&events, 2);
    assert_eq!(history.rejections, 2);
    assert_eq!(history.reviewed, [EventId(3), EventId(5), EventId(7)]);
    assert_eq!(history.feedback, ["feedback 4", "feedback 8"]);

    // A resumed or replaced goal has a new generation and a fresh budget.
    let history = ReviewHistory::replay(&events, 3);
    assert_eq!(history.rejections, 0);
    assert!(history.reviewed.is_empty());
}

#[test]
fn review_messages_include_goal_reply_and_earlier_feedback() {
    let message = build_review_message("ship it", "", &[]);
    assert!(message.starts_with("Review whether the agent has completed the goal below."));
    assert!(message.contains("<goal>\nship it\n</goal>"));
    assert!(message.contains("(the agent's final reply was empty)"));
    assert!(!message.contains("earlier_feedback"));

    let message = build_review_message("ship it", "done", &["add tests".into(), "fix lint".into()]);
    assert!(message.contains("<final_reply>\ndone\n</final_reply>"));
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
