//! Session-scoped timer that reprompts idle agents on their schedules. One
//! actor per session holds every schedule and sleeps until the earliest one.
use crate::bundles::CleanupError;
use actors::{UnboundedMailbox, UnboundedMailboxHandle};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use psa::api::{AgentId, RepromptSchedule, SessionId};
use psa_agents::{
    lifecycle::{AgentLifecycleEvent, SessionLifecycleHook},
    runtime_handle::RuntimeHandle,
};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::{task::JoinHandle, time::Instant};

/// Label on reprompt harness messages.
const REPROMPT_DESCRIPTION: &str = "Reprompt";

/// A schedule the scheduler should run, with the parent it may depend on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSchedule {
    pub schedule: RepromptSchedule,
    pub parent: Option<AgentId>,
}

#[derive(Clone)]
pub struct RepromptHandle {
    sender: UnboundedMailboxHandle<Command>,
}

impl RepromptHandle {
    /// Replace an agent's schedule; `None` stops it. `revision` is the ID of
    /// the event that saved it, so an older update never overwrites a newer one.
    pub fn update(&self, agent: AgentId, revision: u64, schedule: Option<ActiveSchedule>) {
        let _ = self.sender.send(Command::Update {
            agent,
            revision,
            schedule,
        });
    }
}

impl SessionLifecycleHook for RepromptHandle {
    fn notify(&self, event: AgentLifecycleEvent) {
        let _ = self.sender.send(Command::Lifecycle(event));
    }
}

struct AbortTask(JoinHandle<()>);

pub(crate) struct RepromptScheduler {
    handle: RepromptHandle,
    task: Option<AbortTask>,
}

impl RepromptScheduler {
    pub(crate) fn start(session: SessionId, runtime: RuntimeHandle) -> Self {
        let (sender, mailbox) = actors::unbounded_channel();
        let task = tokio::spawn(State::new(session, runtime).run(mailbox));
        Self {
            handle: RepromptHandle { sender },
            task: Some(AbortTask(task)),
        }
    }

    pub(crate) fn handle(&self) -> RepromptHandle {
        self.handle.clone()
    }

    pub(crate) async fn cleanup(&mut self) -> Result<(), CleanupError> {
        let Some(mut task) = self.task.take() else {
            return Ok(());
        };
        let _ = self.handle.sender.send(Command::Shutdown);
        match tokio::time::timeout(Duration::from_secs(2), &mut task.0).await {
            Ok(result) => result.map_err(|error| CleanupError::new(error.to_string())),
            Err(_) => {
                task.0.abort();
                Err(CleanupError::new("Reprompt scheduler shutdown timed out"))
            }
        }
    }
}

impl Drop for RepromptScheduler {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.0.abort();
        }
    }
}

enum Command {
    Update {
        agent: AgentId,
        revision: u64,
        schedule: Option<ActiveSchedule>,
    },
    Lifecycle(AgentLifecycleEvent),
    Shutdown,
}

struct Entry {
    active: ActiveSchedule,
    /// When to reprompt next; `None` waits for a lifecycle event to re-arm,
    /// such as the agent's run finishing or its parent starting.
    next_fire: Option<Instant>,
}

struct State {
    session: SessionId,
    runtime: RuntimeHandle,
    entries: HashMap<AgentId, Entry>,
    /// Latest applied revision per agent, kept after a schedule is removed.
    revisions: HashMap<AgentId, u64>,
    /// Agents in this session with a logical run in progress.
    running: HashSet<AgentId>,
    /// Submissions run apart from the loop so the supervisor never waits on it.
    submissions: FuturesUnordered<BoxFuture<'static, ()>>,
}

impl State {
    fn new(session: SessionId, runtime: RuntimeHandle) -> Self {
        Self {
            session,
            runtime,
            entries: HashMap::new(),
            revisions: HashMap::new(),
            running: HashSet::new(),
            submissions: FuturesUnordered::new(),
        }
    }

    async fn run(mut self, mut mailbox: UnboundedMailbox<Command>) {
        loop {
            let next_fire = self
                .entries
                .values()
                .filter_map(|entry| entry.next_fire)
                .min();
            tokio::select! {
                command = mailbox.recv() => match command {
                    None | Some(Command::Shutdown) => return,
                    Some(command) => self.handle_command(command),
                },
                _ = sleep_until(next_fire) => self.fire_due(),
                Some(()) = self.submissions.next(), if !self.submissions.is_empty() => {}
            }
        }
    }

    fn handle_command(&mut self, command: Command) {
        match command {
            Command::Update {
                agent,
                revision,
                schedule,
            } => self.apply_update(agent, revision, schedule),
            Command::Lifecycle(event) => self.apply_lifecycle_event(event),
            Command::Shutdown => {}
        }
    }

    fn apply_update(&mut self, agent: AgentId, revision: u64, schedule: Option<ActiveSchedule>) {
        if self
            .revisions
            .get(&agent)
            .is_some_and(|latest| *latest > revision)
        {
            return;
        }
        self.revisions.insert(agent, revision);

        let Some(active) = schedule else {
            self.entries.remove(&agent);
            return;
        };
        // A running agent arms its schedule when the run finishes.
        let next_fire = (!self.running.contains(&agent)).then(|| next_wait(&active.schedule));
        self.entries.insert(agent, Entry { active, next_fire });
    }

    fn apply_lifecycle_event(&mut self, event: AgentLifecycleEvent) {
        match event {
            AgentLifecycleEvent::Started {
                session_id,
                agent_id,
                ..
            } if session_id == self.session => {
                self.running.insert(agent_id);
                if let Some(entry) = self.entries.get_mut(&agent_id) {
                    entry.next_fire = None;
                }
                self.arm_waiting_children(agent_id);
            }
            AgentLifecycleEvent::Finished {
                session_id,
                agent_id,
                ..
            } if session_id == self.session => {
                self.running.remove(&agent_id);
                // Interrupted runs re-arm too; ticks skip until the agent resumes.
                if let Some(entry) = self.entries.get_mut(&agent_id) {
                    entry.next_fire = Some(next_wait(&entry.active.schedule));
                }
            }
            _ => {}
        }
    }

    /// Children that waited for this parent to run start a fresh wait.
    fn arm_waiting_children(&mut self, parent: AgentId) {
        for (agent, entry) in &mut self.entries {
            let waiting = entry.active.schedule.while_parent_busy
                && entry.active.parent == Some(parent)
                && entry.next_fire.is_none()
                && !self.running.contains(agent);
            if waiting {
                entry.next_fire = Some(next_wait(&entry.active.schedule));
            }
        }
    }

    fn fire_due(&mut self) {
        let now = Instant::now();
        for (agent, entry) in &mut self.entries {
            if entry.next_fire.is_none_or(|fire| fire > now) {
                continue;
            }
            if self.running.contains(agent) {
                entry.next_fire = None;
                continue;
            }
            let parent_running = entry
                .active
                .parent
                .is_some_and(|parent| self.running.contains(&parent));
            if entry.active.schedule.while_parent_busy && !parent_running {
                entry.next_fire = None;
                continue;
            }

            // Skipped submissions, for a busy or interrupted agent, keep the
            // schedule; a run that does start clears this when it begins.
            entry.next_fire = Some(next_wait(&entry.active.schedule));
            self.submissions.push(Box::pin(submit_reprompt(
                self.runtime.clone(),
                self.session,
                *agent,
                entry.active.schedule.prompt.clone(),
            )));
        }
    }
}

async fn submit_reprompt(
    runtime: RuntimeHandle,
    session: SessionId,
    agent: AgentId,
    prompt: String,
) {
    let content = crate::prompts::text(prompt);
    match runtime
        .submit_if_idle(session, agent, content, REPROMPT_DESCRIPTION.into())
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => tracing::debug!(agent = agent.0, "reprompt skipped: agent not idle"),
        Err(error) => tracing::debug!(agent = agent.0, %error, "reprompt not delivered"),
    }
}

/// Interval plus a random delay up to the jitter bound, from now.
fn next_wait(schedule: &RepromptSchedule) -> Instant {
    let jitter = match schedule.effective_jitter_secs() {
        0 => 0,
        bound => rand::random_range(0..=bound * 1000),
    };
    Instant::now() + Duration::from_secs(schedule.interval_secs) + Duration::from_millis(jitter)
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
#[path = "../../tests/bundles/reprompt/scheduler/tests.rs"]
mod tests;
