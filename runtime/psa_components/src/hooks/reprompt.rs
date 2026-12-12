//! Handler for the `Reprompt` command: saves the schedule in the agent's trace
//! and hands it to the session's reprompt scheduler.
use super::{AgentCommand, CommandHook, CommandResult, HookError};
use crate::bundles::reprompt::{
    RepromptHandle, apply_command, build_active_schedule, describe_state, restore_schedule,
    state_event,
};
use psa::api::{CommandOutcome, RepromptCommand};
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use std::time::Duration;

pub struct RepromptHook {
    scheduler: RepromptHandle,
}

impl RepromptHook {
    pub(crate) fn new(scheduler: RepromptHandle) -> Self {
        Self { scheduler }
    }

    async fn run_command(
        &self,
        context: &mut AgentContext<'_>,
        command: &RepromptCommand,
    ) -> Result<CommandResult, HookError> {
        let agent = context.agent().clone();
        let current = restore_schedule(agent.id, &context.load_all_events().await?).state;
        if matches!(command, RepromptCommand::Show) {
            return Ok(succeeded(describe_state(current.as_ref())));
        }

        let next = match apply_command(
            current.as_ref(),
            command,
            agent.subagent_parent_id.is_some(),
        ) {
            Ok(next) => next,
            Err(message) => {
                return Ok(CommandResult {
                    outcome: CommandOutcome::Failed,
                    output: Some(message),
                });
            }
        };

        let saved = context.save_events(&[state_event(next.as_ref())]).await?;
        let revision = saved.first().map_or(0, |event| event.id.0);
        self.scheduler.update(
            agent.id,
            revision,
            build_active_schedule(&agent, next.as_ref()),
        );
        Ok(succeeded(describe_state(next.as_ref())))
    }
}

fn succeeded(output: String) -> CommandResult {
    CommandResult {
        outcome: CommandOutcome::Succeeded,
        output: Some(output),
    }
}

impl CommandHook for RepromptHook {
    fn name(&self) -> &'static str {
        "Reprompt"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(3)
    }

    async fn handle_command(
        &mut self,
        context: &mut AgentContext<'_>,
        command: &AgentCommand,
        _cancellation: Cancellation,
    ) -> Result<Option<CommandResult>, HookError> {
        let AgentCommand::Reprompt(command) = command else {
            return Ok(None);
        };
        // Not raced against cancellation: dropping the command after its event
        // commits would leave the scheduler behind the saved schedule. Its
        // database work is short, within the cancellation timeout.
        self.run_command(context, command).await.map(Some)
    }
}
