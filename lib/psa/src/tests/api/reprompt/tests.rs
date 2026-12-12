use super::{RepromptCommand, RepromptSchedule};

fn schedule(interval_secs: u64, jitter_secs: Option<u64>, parent: bool) -> RepromptSchedule {
    RepromptSchedule {
        prompt: "check the queue".into(),
        interval_secs,
        jitter_secs,
        while_parent_busy: parent,
    }
}

#[test]
fn parses_keywords_and_schedules_and_round_trips_arguments() {
    let cases = [
        ("", RepromptCommand::Show),
        (" Pause ", RepromptCommand::Pause),
        ("resume", RepromptCommand::Resume),
        ("clear", RepromptCommand::Clear),
        (
            "10m check the queue",
            RepromptCommand::Set(schedule(600, None, false)),
        ),
        (
            "90 check the queue",
            RepromptCommand::Set(schedule(90, None, false)),
        ),
        (
            "2h~5m --while-parent-busy check the queue",
            RepromptCommand::Set(schedule(7200, Some(300), true)),
        ),
        (
            "1d~0 check the queue",
            RepromptCommand::Set(schedule(86400, Some(0), false)),
        ),
    ];
    for (arguments, expected) in cases {
        let parsed = RepromptCommand::parse(arguments).unwrap();
        assert_eq!(parsed, expected, "{arguments:?}");
        assert_eq!(RepromptCommand::parse(&parsed.args()).unwrap(), parsed);
    }
}

#[test]
fn rejects_bad_durations_short_intervals_and_empty_prompts() {
    for arguments in ["soon check", "10x check", "5s check", "10m", "10m~1q check"] {
        assert!(
            RepromptCommand::parse(arguments).is_err(),
            "{arguments:?} should be rejected"
        );
    }
}

#[test]
fn default_jitter_is_a_tenth_of_the_interval_capped_at_five_minutes() {
    assert_eq!(schedule(600, None, false).effective_jitter_secs(), 60);
    assert_eq!(schedule(86400, None, false).effective_jitter_secs(), 300);
    assert_eq!(schedule(600, Some(0), false).effective_jitter_secs(), 0);
}
