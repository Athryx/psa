use super::*;
use crate::api::events::{EventType, Thinking};
use llm_api::api::{HistoryItemMetadata, Reasoning};

fn thinking(revision: u64, summary: &[&str]) -> PendingEvent {
    PendingEvent {
        id: "turn:0".into(),
        revision,
        session_id: SessionId(1),
        agent_id: AgentId(2),
        kind: EventType::Thinking(Thinking {
            contents: Reasoning {
                summary: summary.iter().map(|part| (*part).to_owned()).collect(),
                opaque_state: None,
            },
            metadata: HistoryItemMetadata::default(),
        }),
    }
}

fn summary(event: &PendingEvent) -> Vec<String> {
    let EventType::Thinking(thinking) = &event.kind else {
        panic!("expected thinking");
    };
    thinking.contents.summary.clone()
}

#[test]
fn appended_text_and_items_round_trip() {
    let previous = thinking(1, &["Look"]);
    let next = thinking(2, &["Looking at", "Then"]);

    let delta = PendingDelta::between(&previous, &next).unwrap();
    assert_eq!(delta.base_revision, 1);
    assert_eq!(delta.revision, 2);
    assert_eq!(delta.ops.len(), 2);

    let encoded = serde_json::to_string(&delta).unwrap();
    assert!(
        !encoded.contains("Look\""),
        "delta resent old text: {encoded}"
    );
    let delta: PendingDelta = serde_json::from_str(&encoded).unwrap();

    let mut local = previous;
    local.apply_delta(&delta).unwrap();
    assert_eq!(local.revision, 2);
    assert_eq!(summary(&local), ["Looking at", "Then"]);
}

#[test]
fn non_append_changes_need_a_full_upsert() {
    let previous = thinking(1, &["Looking"]);
    assert!(PendingDelta::between(&previous, &thinking(2, &["Rewritten"])).is_none());
    assert!(PendingDelta::between(&previous, &thinking(2, &[])).is_none());
}

#[test]
fn unchanged_payload_has_no_ops() {
    let delta = PendingDelta::between(&thinking(1, &["a"]), &thinking(2, &["a"])).unwrap();
    assert!(delta.ops.is_empty());
}

#[test]
fn revision_gaps_are_rejected_without_changes() {
    let delta = PendingDelta::between(&thinking(2, &["a"]), &thinking(3, &["ab"])).unwrap();
    let mut local = thinking(1, &["a"]);

    let error = local.apply_delta(&delta).unwrap_err();
    assert_eq!(
        error,
        PendingDeltaError::RevisionMismatch {
            expected: 2,
            actual: 1
        }
    );
    assert_eq!(local.revision, 1);
    assert_eq!(summary(&local), ["a"]);
}

#[test]
fn merged_deltas_apply_as_one() {
    let first = thinking(1, &["a"]);
    let second = thinking(2, &["ab"]);
    let third = thinking(3, &["abc", "d"]);
    let mut merged = PendingDelta::between(&first, &second).unwrap();
    let next = PendingDelta::between(&second, &third).unwrap();
    assert!(next.follows(&merged));

    merged.merge_following(next);
    assert_eq!(merged.base_revision, 1);
    assert_eq!(merged.revision, 3);
    assert!(matches!(&merged.ops[0], PendingDeltaOp::AppendText { text, .. } if text == "bc"));

    let mut local = first;
    local.apply_delta(&merged).unwrap();
    assert_eq!(summary(&local), ["abc", "d"]);
}
