//! Locating one agent-to-agent message on the other side of the conversation.
//!
//! The server assigns each delivered message a request ID. It is recorded in the
//! received message's source and in the sender's `MessageDelivered` event (on
//! the sending tool result in older transcripts), so both sides are linked by
//! ID rather than by content.
use crate::{RowId, Transcript};
use psa::api::{
    RequestId,
    events::{AgentMessageLink, EventType, FunctionCall, MessageType},
};

/// Where to reveal a message in another agent's transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageLink {
    /// In the sender: the call whose result returned `request_id`. Completion
    /// reports have no such call; callers then reveal the latest activity.
    Sent { request_id: RequestId },
    /// In the recipient: the attributed message delivered by `request_id`.
    Received { request_id: RequestId },
}

/// What ran under one tool call, for its row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CallActivity {
    /// Messages the tool call delivered itself.
    pub deliveries: Vec<AgentMessageLink>,
    /// CodeMode or bash function calls made under it, in order, each with the
    /// messages it delivered.
    pub function_calls: Vec<(FunctionCall, Vec<AgentMessageLink>)>,
}

impl CallActivity {
    /// Group `FunctionCall` and `MessageDelivered` events of one tool call.
    /// A delivery can arrive before its function call is recorded; it is
    /// attached once both are present.
    pub fn build<'a>(events: impl IntoIterator<Item = &'a EventType>) -> Self {
        let mut activity = Self::default();
        let mut by_function = Vec::new();
        for event in events {
            match event {
                EventType::FunctionCall(call) => {
                    activity.function_calls.push((call.clone(), Vec::new()));
                }
                EventType::MessageDelivered(delivered) => match &delivered.function_call_id {
                    Some(id) => by_function.push((id.clone(), delivered.link.clone())),
                    None => activity.deliveries.push(delivered.link.clone()),
                },
                _ => {}
            }
        }
        for (function_call_id, link) in by_function {
            let call = activity
                .function_calls
                .iter_mut()
                .find(|(call, _)| call.function_call_id.as_ref() == Some(&function_call_id));
            if let Some((_, links)) = call {
                links.push(link);
            }
        }
        activity
    }

    pub fn is_empty(&self) -> bool {
        self.deliveries.is_empty() && self.function_calls.is_empty()
    }
}

impl MessageLink {
    /// The newest loaded row this link points at, if any. `None` for a
    /// completion report, or when the row is outside the loaded history.
    pub fn find(&self, transcript: &Transcript) -> Option<RowId> {
        match self {
            Self::Sent { request_id } => {
                let call_id = find_row(transcript, |kind| match kind {
                    EventType::MessageDelivered(delivered)
                        if delivered.link.request_id == *request_id =>
                    {
                        delivered.tool_call_id.clone()
                    }
                    EventType::ToolResult(result) => result
                        .delivery
                        .as_ref()
                        .filter(|delivery| delivery.request_id == *request_id)
                        .map(|_| result.call_id.clone()),
                    _ => None,
                })?
                .1;
                find_row(transcript, |kind| {
                    matches!(kind, EventType::ToolCall(call) if call.call_id == call_id)
                        .then_some(())
                })
                .map(|(id, ())| id)
            }
            Self::Received { request_id } => find_row(transcript, |kind| {
                let EventType::Message(message) = kind else {
                    return None;
                };
                (message.message_type == MessageType::Subagent
                    && message
                        .source
                        .as_ref()
                        .is_some_and(|source| source.request_id == *request_id))
                .then_some(())
            })
            .map(|(id, ())| id),
        }
    }
}

fn find_row<T>(
    transcript: &Transcript,
    mut select: impl FnMut(&EventType) -> Option<T>,
) -> Option<(RowId, T)> {
    (0..transcript.row_count()).rev().find_map(|index| {
        let id = transcript.row_id_at(index)?;
        let payload = transcript.row_payload(&id)?;
        select(payload.kind()).map(|value| (id, value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use psa::api::{
        AgentId, PendingEvent, SessionId, StreamMessage, ToolId,
        events::{FunctionSurface, Message, MessageDelivered, ToolCall, ToolResult},
    };

    fn transcript(kinds: Vec<EventType>) -> Transcript {
        let mut transcript = Transcript::new(SessionId(1), Some(AgentId(1)));
        for (index, kind) in kinds.into_iter().enumerate() {
            transcript.apply(StreamMessage::Upsert {
                pending: PendingEvent {
                    id: format!("{index:06}").into(),
                    revision: 1,
                    session_id: SessionId(1),
                    agent_id: AgentId(1),
                    kind,
                },
            });
        }
        transcript
    }

    fn call(id: &str) -> EventType {
        EventType::ToolCall(ToolCall {
            call_id: id.into(),
            tool_name: "send_message".into(),
            arguments: r#"{"agent_name":"worker","message":"same text"}"#.into(),
            metadata: Default::default(),
        })
    }

    fn result(id: &str, request: &str) -> EventType {
        EventType::ToolResult(ToolResult {
            delivery: Some(AgentMessageLink {
                request_id: request.into(),
                sender: AgentId(1),
                sender_name: "sender".into(),
                recipient: AgentId(2),
                recipient_name: "recipient".into(),
            }),
            call_id: id.into(),
            content: Message::text(MessageType::Agent, "Message sent to \"worker\".").content,
            error: false,
            metadata: Default::default(),
        })
    }

    fn received(request: &str) -> EventType {
        EventType::Message(Message {
            source: Some(AgentMessageLink {
                request_id: request.into(),
                sender: AgentId(1),
                sender_name: "sender".into(),
                recipient: AgentId(2),
                recipient_name: "recipient".into(),
            }),
            ..Message::text(MessageType::Subagent, "same text")
        })
    }

    #[test]
    fn sent_links_resolve_the_call_by_its_results_request_id() {
        let sender = transcript(vec![
            call("a"),
            result("a", "r1"),
            call("b"),
            result("b", "r2"),
        ]);
        let link = MessageLink::Sent {
            request_id: "r1".into(),
        };
        assert_eq!(link.find(&sender), sender.row_id_at(0));
        let missing = MessageLink::Sent {
            request_id: "r3".into(),
        };
        assert_eq!(missing.find(&sender), None);
    }

    #[test]
    fn received_links_match_by_request_id_not_text() {
        let recipient = transcript(vec![received("r1"), received("r2")]);
        let link = MessageLink::Received {
            request_id: "r1".into(),
        };
        assert_eq!(link.find(&recipient), recipient.row_id_at(0));
    }

    fn link(request: &str) -> AgentMessageLink {
        AgentMessageLink {
            request_id: request.into(),
            sender: AgentId(1),
            sender_name: "sender".into(),
            recipient: AgentId(2),
            recipient_name: "recipient".into(),
        }
    }

    fn delivered(request: &str, call: &str, function_call: Option<&str>) -> EventType {
        EventType::MessageDelivered(MessageDelivered {
            link: link(request),
            tool_call_id: Some(call.into()),
            function_call_id: function_call.map(Into::into),
        })
    }

    fn function_call(call: &str, id: &str) -> EventType {
        EventType::FunctionCall(FunctionCall {
            surface: FunctionSurface::CodeMode,
            tool_call_id: Some(call.into()),
            bash_session: None,
            function_call_id: Some(id.into()),
            function_id: Some(ToolId::SendMessage),
            name: "send_message".into(),
            arguments: serde_json::json!({}),
            output: String::new(),
            error: String::new(),
            exit_code: None,
            failed: false,
            duration: Default::default(),
        })
    }

    #[test]
    fn sent_links_resolve_the_call_by_its_delivered_event() {
        let sender = transcript(vec![
            call("a"),
            // A CodeMode delivery is saved before its function call.
            delivered("r1", "a", Some("fc1")),
            function_call("a", "fc1"),
            call("b"),
            delivered("r2", "b", None),
        ]);
        for (request, row) in [("r1", 0), ("r2", 3)] {
            let link = MessageLink::Sent {
                request_id: request.into(),
            };
            assert_eq!(link.find(&sender), sender.row_id_at(row));
        }
    }

    #[test]
    fn call_activity_groups_deliveries_under_their_function_calls() {
        let sender = transcript(vec![
            call("a"),
            delivered("r1", "a", Some("fc1")),
            function_call("a", "fc1"),
            function_call("a", "fc2"),
            delivered("r2", "a", None),
            call("b"),
            result("b", "r3"),
        ]);
        let activity = sender.call_activity(AgentId(1), "a");
        assert_eq!(activity.deliveries, vec![link("r2")]);
        assert_eq!(activity.function_calls.len(), 2);
        assert_eq!(activity.function_calls[0].1, vec![link("r1")]);
        assert!(activity.function_calls[1].1.is_empty());

        // An older transcript's delivery on the tool result.
        let legacy = sender.call_activity(AgentId(1), "b");
        assert_eq!(legacy.deliveries[0].request_id, "r3".into());
        assert!(legacy.function_calls.is_empty());
        assert!(sender.call_activity(AgentId(1), "c").is_empty());
    }
}
