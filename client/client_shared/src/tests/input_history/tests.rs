use super::*;
use psa::api::{
    AgentId, CommandOutcome, EventEnvelope, SessionId,
    events::{CommandRecord, Event, EventId, Message},
};

fn event(id: u64, kind: EventType) -> EventEnvelope {
    EventEnvelope {
        session_id: SessionId(1),
        agent_id: AgentId(2),
        position: id + 100,
        event: Event {
            id: EventId(id),
            source_agent_id: AgentId(2),
            timestamp: time::OffsetDateTime::UNIX_EPOCH,
            kind,
        },
    }
}

fn human(id: u64, text: &str) -> EventEnvelope {
    event(
        id,
        EventType::Message(Message::text(MessageType::Human, text)),
    )
}

fn reply(id: u64) -> EventEnvelope {
    event(
        id,
        EventType::Message(Message::text(MessageType::Agent, "reply")),
    )
}

fn command(id: u64, name: &str, args: &str) -> EventEnvelope {
    event(
        id,
        EventType::Command(CommandRecord {
            name: name.into(),
            args: args.into(),
            outcome: CommandOutcome::Succeeded,
            output: None,
        }),
    )
}

fn page(events: Vec<EventEnvelope>, next_before: Option<u64>) -> EventsPage {
    EventsPage {
        events,
        pending: Vec::new(),
        queries: Vec::new(),
        next_after: 0,
        next_before,
        has_older: next_before.is_some(),
        head: 100,
        has_more: false,
    }
}

fn transcript(events: Vec<EventEnvelope>, next_before: Option<u64>) -> Transcript {
    let mut transcript = Transcript::new(SessionId(1), Some(AgentId(2)));
    transcript.bootstrap(page(events, next_before));
    transcript
}

fn show(text: &str) -> RecallStep {
    RecallStep::Show(text.into())
}

#[test]
fn messages_and_commands_are_recalled_in_order_and_the_draft_returns() {
    let transcript = transcript(
        vec![
            human(1, "first"),
            reply(2),
            command(3, "goal", "fix it"),
            human(4, "again"),
            human(5, "again"),
        ],
        None,
    );
    let mut history = InputHistory::new(Frontend::Gui);

    assert_eq!(history.recall_next(&transcript, "draft"), None);
    assert_eq!(history.recall_previous(&transcript, "draft"), show("again"));
    assert!(history.is_recalled("again"));
    assert_eq!(
        history.recall_previous(&transcript, "again"),
        show("/goal fix it"),
        "a repeated input takes one step"
    );
    assert_eq!(
        history.recall_previous(&transcript, "/goal fix it"),
        show("first")
    );
    assert_eq!(
        history.recall_previous(&transcript, "first"),
        RecallStep::Unchanged
    );

    for (current, next) in [
        ("first", "/goal fix it"),
        ("/goal fix it", "again"),
        ("again", "draft"),
    ] {
        assert_eq!(
            history.recall_next(&transcript, current).as_deref(),
            Some(next)
        );
    }
    assert!(!history.is_recalled("draft"));
}

#[test]
fn an_edited_entry_becomes_the_draft() {
    let transcript = transcript(vec![human(1, "first"), human(2, "second")], None);
    let mut history = InputHistory::new(Frontend::Gui);
    history.recall_previous(&transcript, "");
    history.recall_previous(&transcript, "second");

    assert_eq!(
        history.recall_previous(&transcript, "first, edited"),
        show("second")
    );
    assert_eq!(
        history.recall_next(&transcript, "second").as_deref(),
        Some("first, edited")
    );
}

#[test]
fn literal_slash_text_is_recalled_as_it_was_typed() {
    for sent in ["/goal as text", "//comment", "/usr/bin", "plain"] {
        let transcript = transcript(vec![human(1, sent)], None);
        let mut history = InputHistory::new(Frontend::Gui);
        let RecallStep::Show(text) = history.recall_previous(&transcript, "") else {
            panic!("{sent} was not recalled");
        };
        assert_eq!(
            parse_composer_input(&text, Frontend::Gui),
            ComposerInput::Text(sent.into())
        );
    }
}

#[test]
fn older_inputs_are_paged_in_without_changing_the_transcript() {
    let transcript = transcript(vec![reply(30), human(31, "new")], Some(30));
    let mut history = InputHistory::new(Frontend::Tui);
    history.recall_previous(&transcript, "");

    assert_eq!(
        history.recall_previous(&transcript, "new"),
        RecallStep::LoadBefore(30)
    );
    assert_eq!(
        history.recall_previous(&transcript, "new"),
        RecallStep::Unchanged,
        "one request at a time"
    );
    // A page without inputs continues to the one before it.
    let empty = page(vec![reply(20)], Some(20));
    assert_eq!(
        history.apply_older_page(30, empty, &transcript, "new"),
        RecallStep::LoadBefore(20)
    );
    let oldest = page(vec![human(1, "old"), command(2, "compact", "")], None);
    assert_eq!(
        history.apply_older_page(20, oldest, &transcript, "new"),
        show("/compact")
    );
    assert_eq!(
        history.recall_previous(&transcript, "/compact"),
        show("old")
    );
    assert_eq!(
        history.recall_previous(&transcript, "old"),
        RecallStep::Unchanged
    );
    assert_eq!(
        history.recall_next(&transcript, "old").as_deref(),
        Some("/compact")
    );
    assert_eq!(
        history.recall_next(&transcript, "/compact").as_deref(),
        Some("new")
    );
    assert_eq!(transcript.row_count(), 2);
}

#[test]
fn edits_failures_and_stalled_cursors_stop_paging() {
    let transcript = transcript(vec![reply(30)], Some(30));
    let mut history = InputHistory::new(Frontend::Tui);
    history.recall_previous(&transcript, "");
    history.cancel_request(30);
    assert_eq!(
        history.recall_previous(&transcript, ""),
        RecallStep::LoadBefore(30),
        "a failed request can be retried"
    );
    let older = page(vec![human(20, "old")], Some(20));
    assert_eq!(
        history.apply_older_page(30, older, &transcript, "typed meanwhile"),
        RecallStep::Unchanged
    );
    assert_eq!(history.recall_previous(&transcript, ""), show("old"));

    assert_eq!(
        history.recall_previous(&transcript, "old"),
        RecallStep::LoadBefore(20)
    );
    let stalled = page(Vec::new(), Some(20));
    assert_eq!(
        history.apply_older_page(20, stalled, &transcript, "old"),
        RecallStep::Unchanged
    );
}

#[test]
fn a_reloaded_transcript_drops_pages_it_no_longer_adjoins() {
    let before = transcript(vec![reply(30)], Some(30));
    let mut history = InputHistory::new(Frontend::Tui);
    history.recall_previous(&before, "");
    let older = page(vec![human(1, "old")], None);
    history.apply_older_page(30, older, &before, "");

    let reloaded = transcript(vec![reply(90)], Some(90));
    assert_eq!(
        history.recall_previous(&reloaded, ""),
        RecallStep::LoadBefore(90)
    );
}

#[test]
fn cleared_text_is_newest_until_something_is_sent() {
    let mut transcript = transcript(vec![human(1, "first")], None);
    let mut history = InputHistory::new(Frontend::Tui);
    history.save_cleared("one".into());
    history.save_cleared("two".into());
    history.save_cleared("  ".into());
    assert_eq!(history.recall_previous(&transcript, ""), show("two"));
    assert_eq!(history.recall_previous(&transcript, "two"), show("one"));
    assert_eq!(history.recall_previous(&transcript, "one"), show("first"));
    assert_eq!(
        history.recall_next(&transcript, "first").as_deref(),
        Some("one")
    );

    // Clearing a recalled entry does not add it again.
    history.save_cleared("one".into());
    assert_eq!(history.recall_previous(&transcript, ""), show("two"));

    history.finish_submission(&transcript);
    transcript.merge_history(page(vec![human(2, "sent")], None));
    history.save_cleared("three".into());
    let mut current = String::new();
    for text in ["three", "sent", "two", "one", "first"] {
        assert_eq!(history.recall_previous(&transcript, &current), show(text));
        current = text.into();
    }
}
