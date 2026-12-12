//! Reprompt: periodically messages an idle agent on a schedule set with the
//! `Reprompt` command, for always-on agents. Schedules persist in the agent's
//! trace; a session-scoped scheduler runs them and the factory restores them
//! when the server starts.
mod scheduler;
mod state;

pub(crate) use scheduler::RepromptScheduler;
pub use scheduler::{ActiveSchedule, RepromptHandle};
pub use state::{RepromptState, StoredSchedule, restore_schedule};
pub(crate) use state::{apply_command, describe_state, state_event};

use super::{Bundle, CleanupError, InstallError, Installer, session::SessionBundleHandle};
use crate::hooks::reprompt::RepromptHook;
use psa::api::{AgentDefinitionId, BundleConfig};
use psa_agents::{Agent, runtime_handle::RuntimeHandle};
use psa_store::Session;
use std::collections::HashMap;

pub struct RepromptBundle {
    scheduler: RepromptHandle,
}

impl RepromptBundle {
    pub fn with_session(resources: &SessionBundleHandle) -> Self {
        Self {
            scheduler: resources.reprompts(),
        }
    }
}

impl Bundle for RepromptBundle {
    fn label(&self) -> String {
        "Reprompt".into()
    }

    fn install(
        &mut self,
        _agent: &Agent,
        _session: &Session,
        installer: &mut Installer,
    ) -> Result<(), InstallError> {
        installer.add_command_hook(RepromptHook::new(self.scheduler.clone()));
        Ok(())
    }

    /// The session owns the scheduler, so schedules outlive this installation.
    async fn cleanup(&mut self) -> Result<(), CleanupError> {
        Ok(())
    }
}

/// The schedule to run for an agent's stored state, if it is active.
pub fn build_active_schedule(
    agent: &Agent,
    state: Option<&RepromptState>,
) -> Option<ActiveSchedule> {
    state
        .filter(|state| state.is_active())
        .map(|state| ActiveSchedule {
            schedule: state.schedule.clone(),
            parent: agent.subagent_parent_id,
        })
}

/// Hand every active schedule to its session's scheduler, starting session
/// components as needed. Runs once when the server starts.
pub(crate) async fn restore_schedules(runtime: RuntimeHandle) {
    let agents = match runtime.list_all_agents().await {
        Ok(agents) => agents,
        Err(error) => {
            tracing::error!(%error, "failed to list agents to restore reprompt schedules");
            return;
        }
    };

    let mut selections: HashMap<AgentDefinitionId, bool> = HashMap::new();
    for agent in agents {
        let selected = match selections.get(&agent.definition_id) {
            Some(selected) => *selected,
            None => {
                let selected = selects_reprompt(&runtime, &agent).await;
                selections.insert(agent.definition_id, selected);
                selected
            }
        };
        if !selected {
            continue;
        }
        if let Err(error) = restore_agent_schedule(&runtime, &agent).await {
            tracing::warn!(agent = agent.id.0, %error, "failed to restore reprompt schedule");
        }
    }
}

/// Whether the agent's definition selects the Reprompt bundle; unreadable
/// definitions are skipped.
async fn selects_reprompt(runtime: &RuntimeHandle, agent: &Agent) -> bool {
    match runtime.get_agent_definition(agent.definition_id).await {
        Ok(definition) => definition
            .bundles
            .iter()
            .any(|bundle| matches!(bundle, BundleConfig::Reprompt)),
        Err(error) => {
            tracing::warn!(agent = agent.id.0, %error, "skipping reprompt restore");
            false
        }
    }
}

async fn restore_agent_schedule(runtime: &RuntimeHandle, agent: &Agent) -> Result<(), String> {
    let events = runtime
        .load_all_agent_events(agent.session_id, agent.id)
        .await
        .map_err(|error| error.to_string())?;
    let stored = restore_schedule(agent.id, &events);
    let Some(schedule) = build_active_schedule(agent, stored.state.as_ref()) else {
        return Ok(());
    };

    let resources = runtime
        .ensure_session_components(agent.session_id)
        .await
        .map_err(|error| error.to_string())?;
    let resources = resources
        .downcast_ref::<SessionBundleHandle>()
        .ok_or("session components were not started by this factory")?;
    resources
        .reprompts()
        .update(agent.id, stored.revision, Some(schedule));
    Ok(())
}
