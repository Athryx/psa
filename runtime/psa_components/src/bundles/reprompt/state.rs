//! Reprompt schedules, persisted as log events in the agent's trace.
use psa::api::{
    AgentId, RepromptCommand, RepromptSchedule,
    events::{Event, EventType, Log},
};
use psa_store::NewEvent;
use serde::{Deserialize, Serialize};

const STATE_NAMESPACE: &str = "psa.reprompt.state";
const STATE_VERSION: u32 = 1;

/// An agent's schedule. A schedule inherited through a fork, rather than saved
/// by the agent itself, is restored paused so a fork never doubles reprompts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepromptState {
    pub schedule: RepromptSchedule,
    pub paused: bool,
    /// Not persisted: whether the schedule came from an ancestor's trace.
    #[serde(skip)]
    pub inherited: bool,
}

impl RepromptState {
    pub fn is_active(&self) -> bool {
        !self.paused && !self.inherited
    }
}

/// The latest schedule on an agent's branch and the event that saved it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredSchedule {
    pub state: Option<RepromptState>,
    /// ID of the saving event, ordering this against other updates; zero when none.
    pub revision: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredState {
    namespace: String,
    version: u32,
    /// `None` records a cleared schedule.
    state: Option<RepromptState>,
}

/// Read the latest valid schedule from an agent's branch, including fork ancestry.
pub fn restore_schedule(agent: AgentId, events: &[Event]) -> StoredSchedule {
    let mut stored = StoredSchedule::default();
    for event in events {
        let EventType::Log(log) = &event.kind else {
            continue;
        };
        if log.error {
            continue;
        }
        let Ok(record) = serde_json::from_str::<StoredState>(&log.message) else {
            continue;
        };
        if record.namespace != STATE_NAMESPACE || record.version != STATE_VERSION {
            continue;
        }
        if record
            .state
            .as_ref()
            .is_some_and(|state| state.schedule.validate().is_err())
        {
            continue;
        }
        stored = StoredSchedule {
            state: record.state.map(|state| RepromptState {
                inherited: event.source_agent_id != agent,
                ..state
            }),
            revision: event.id.0,
        };
    }
    stored
}

pub(crate) fn state_event(state: Option<&RepromptState>) -> NewEvent {
    NewEvent::new(EventType::Log(Log {
        error: false,
        message: serde_json::to_string(&StoredState {
            namespace: STATE_NAMESPACE.into(),
            version: STATE_VERSION,
            state: state.cloned(),
        })
        .expect("reprompt state is serializable"),
    }))
}

/// A command's new state, or why it cannot change the current one.
pub(crate) fn apply_command(
    current: Option<&RepromptState>,
    command: &RepromptCommand,
    has_parent: bool,
) -> Result<Option<RepromptState>, String> {
    let existing = || {
        current
            .cloned()
            .ok_or_else(|| "No reprompt schedule.".to_owned())
    };
    match command {
        RepromptCommand::Show => Err("Show does not change the schedule.".into()),
        RepromptCommand::Set(schedule) => {
            schedule.validate()?;
            if schedule.while_parent_busy && !has_parent {
                return Err("while_parent_busy requires a subagent with a parent.".into());
            }
            Ok(Some(RepromptState {
                schedule: schedule.clone(),
                paused: false,
                inherited: false,
            }))
        }
        RepromptCommand::Pause => {
            let state = existing()?;
            if !state.is_active() {
                return Err("Reprompt schedule is already paused.".into());
            }
            Ok(Some(RepromptState {
                paused: true,
                ..state
            }))
        }
        RepromptCommand::Resume => {
            let state = existing()?;
            if state.is_active() {
                return Err("Reprompt schedule is already active.".into());
            }
            Ok(Some(RepromptState {
                paused: false,
                inherited: false,
                ..state
            }))
        }
        RepromptCommand::Clear => existing().map(|_| None),
    }
}

/// One-line summary for command output.
pub(crate) fn describe_state(state: Option<&RepromptState>) -> String {
    let Some(state) = state else {
        return "No reprompt schedule.".into();
    };
    let status = match (state.paused, state.inherited) {
        (_, true) => "paused (inherited from a fork)",
        (true, false) => "paused",
        (false, false) => "active",
    };
    let schedule = &state.schedule;
    let parent = if schedule.while_parent_busy {
        ", only while the parent runs"
    } else {
        ""
    };
    format!(
        "Reprompt {status}: every {}s idle (+ up to {}s jitter){parent}: {}",
        schedule.interval_secs,
        schedule.effective_jitter_secs(),
        schedule.prompt
    )
}

#[cfg(test)]
#[path = "../../tests/bundles/reprompt/state/tests.rs"]
mod tests;
