//! Lists the agent's bash commands as their own system-prompt section.
//! Installed by the Bash bundle; forks preserve their inherited prompt.

use super::{Hook, HookError};
use crate::bash_functions::{PSA_HELP, format_listing};
use psa::api::events::{EventType, Message};
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::NewEvent;
use std::time::Duration;

pub struct BashFunctionsHook;

impl Hook for BashFunctionsHook {
    fn name(&self) -> &'static str {
        "BashFunctions"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    async fn run(
        &mut self,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<(), HookError> {
        if context.agent().forked_from.is_some() {
            return Ok(());
        }
        let functions = context.bash_functions();
        if !functions
            .iter()
            .any(|function| function.definition().name != PSA_HELP)
        {
            return Ok(());
        }

        let section = format!(
            "# Bash commands\n\nThese commands are on PATH in your bash sessions and \
             work like other programs, in pipelines and scripts. Each takes --help; \
             commands that print data take --json for output to pipe into jq. \
             {PSA_HELP} lists them.\n\n{}",
            format_listing(functions)
        );
        let events = [NewEvent::new(EventType::Message(Message::system(
            section,
            "Bash commands",
        )))];
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Ok(()),
            result = context.save_events(&events) => { result?; },
        }
        Ok(())
    }
}
