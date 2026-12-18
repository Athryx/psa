//! `psa-help`: lists the session's commands, or shows one command's help.

use super::{BashFunction, BashInvocation};
use crate::agent_functions::{AgentFunction, BashSurface, FunctionError, FunctionErrorKind};
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use std::time::Duration;

pub const PSA_HELP: &str = "psa-help";

#[derive(clap::Args)]
pub struct PsaHelpInput {
    /// Command to show help for; lists every command when omitted.
    command: Option<String>,
}

/// Installed by the Bash bundle alongside any other bundle's commands.
pub struct PsaHelp;

impl AgentFunction for PsaHelp {
    type Input = PsaHelpInput;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::PsaHelp
    }

    fn name(&self) -> &'static str {
        "psa_help"
    }

    fn description(&self) -> String {
        "List these commands, or show one command's help".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        input: PsaHelpInput,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let functions = std::sync::Arc::clone(context.bash_functions());
        let Some(name) = input.command else {
            return Ok(format_listing(&functions));
        };

        let function = functions
            .iter()
            .find(|function| function.definition().name == name)
            .ok_or_else(|| FunctionError::failed(format!("no command named {name}")))?;
        let invocation = BashInvocation {
            args: vec!["--help".into()],
            stdin: None,
        };
        let output = function.execute(invocation, context, cancellation).await;
        if output.exit_code != 0 {
            let kind = match output.exit_code {
                130 => FunctionErrorKind::Cancelled,
                _ => FunctionErrorKind::Failed,
            };
            return Err(FunctionError::new(kind, output.stderr.trim_end()));
        }
        Ok(output.stdout)
    }
}

impl BashSurface for PsaHelp {}

/// One line per command: its name, padded, and its summary.
pub(crate) fn format_listing(functions: &[Box<dyn BashFunction>]) -> String {
    let definitions: Vec<_> = functions
        .iter()
        .map(|function| function.definition())
        .collect();
    let width = definitions
        .iter()
        .map(|definition| definition.name.len())
        .max()
        .unwrap_or(0);
    definitions
        .iter()
        .map(|definition| format!("{:width$}  {}\n", definition.name, definition.summary))
        .collect()
}
