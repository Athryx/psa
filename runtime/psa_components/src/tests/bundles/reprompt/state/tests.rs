use super::*;
use psa::api::events::EventId;
use time::OffsetDateTime;

fn schedule() -> RepromptSchedule {
    RepromptSchedule {
        prompt: "check the queue".into(),
        interval_secs: 60,
        jitter_secs: None,
        while_parent_busy: false,
    }
}

fn active() -> RepromptState {
    RepromptState {
        schedule: schedule(),
        paused: false,
        inherited: false,
    }
}

fn saved(id: u64, source: u64, state: Option<&RepromptState>) -> Event {
    Event {
        id: EventId(id),
        source_agent_id: AgentId(source),
        timestamp: OffsetDateTime::UNIX_EPOCH,
        kind: state_event(state).kind,
    }
}

#[test]
fn restore_uses_the_latest_record_and_pauses_inherited_schedules() {
    let me = AgentId(2);
    let other_log = Event {
        id: EventId(4),
        source_agent_id: me,
        timestamp: OffsetDateTime::UNIX_EPOCH,
        kind: EventType::Log(Log {
            error: false,
            message: r#"{"namespace":"psa.goal.state","version":1}"#.into(),
        }),
    };

    let inherited = restore_schedule(me, &[saved(3, 1, Some(&active())), other_log.clone()]);
    assert_eq!(inherited.revision, 3);
    let state = inherited.state.unwrap();
    assert!(state.inherited && !state.is_active());

    let own = restore_schedule(
        me,
        &[saved(3, 1, Some(&active())), saved(5, 2, Some(&active()))],
    );
    assert_eq!(own.revision, 5);
    assert!(own.state.unwrap().is_active());

    let cleared = restore_schedule(me, &[saved(5, 2, Some(&active())), saved(6, 2, None)]);
    assert_eq!(
        cleared,
        StoredSchedule {
            state: None,
            revision: 6
        }
    );

    assert_eq!(
        restore_schedule(me, &[other_log]),
        StoredSchedule::default()
    );
}

#[test]
fn commands_transition_between_active_paused_and_cleared() {
    let set = RepromptCommand::Set(schedule());
    assert_eq!(apply_command(None, &set, false), Ok(Some(active())));
    assert!(apply_command(None, &RepromptCommand::Pause, false).is_err());
    assert!(apply_command(None, &RepromptCommand::Clear, false).is_err());

    let paused = apply_command(Some(&active()), &RepromptCommand::Pause, false)
        .unwrap()
        .unwrap();
    assert!(paused.paused);
    assert!(apply_command(Some(&paused), &RepromptCommand::Pause, false).is_err());
    assert_eq!(
        apply_command(Some(&paused), &RepromptCommand::Resume, false),
        Ok(Some(active()))
    );
    assert!(apply_command(Some(&active()), &RepromptCommand::Resume, false).is_err());
    assert_eq!(
        apply_command(Some(&paused), &RepromptCommand::Clear, false),
        Ok(None)
    );

    let forked = RepromptState {
        inherited: true,
        ..active()
    };
    assert_eq!(
        apply_command(Some(&forked), &RepromptCommand::Resume, false),
        Ok(Some(active()))
    );
}

#[test]
fn set_validates_the_schedule_and_parent_requirement() {
    let short = RepromptSchedule {
        interval_secs: 1,
        ..schedule()
    };
    assert!(apply_command(None, &RepromptCommand::Set(short), false).is_err());

    let parent = RepromptSchedule {
        while_parent_busy: true,
        ..schedule()
    };
    let command = RepromptCommand::Set(parent);
    assert!(apply_command(None, &command, false).is_err());
    assert!(apply_command(None, &command, true).is_ok());
}
