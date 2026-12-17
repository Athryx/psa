//! `psa-help`: lists the session's commands, or shows one command's help.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, BashFunctionEntry, BashInvocation,
    CommandError, typed_bash_execute,
};
use psa_agents::cancellation::Cancellation;
use std::time::Duration;

pub const PSA_HELP: &str = "psa-help";

#[derive(clap::Args)]
struct PsaHelpArgs {
    /// Command to show help for; lists every command when omitted.
    command: Option<String>,
}

/// Installed by the Bash bundle alongside any other bundle's commands.
pub struct PsaHelp;

impl PsaHelp {
    async fn execute_typed(
        &self,
        arguments: PsaHelpArgs,
        _stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        cancellation: Cancellation,
    ) -> Result<String, CommandError> {
        let functions = context.bash_functions();
        let Some(name) = arguments.command else {
            return Ok(format_listing(functions));
        };

        let entry = functions
            .iter()
            .find(|entry| entry.name() == name)
            .ok_or_else(|| CommandError::new(format!("{PSA_HELP}: no command named {name}")))?;
        let invocation = BashInvocation {
            args: vec!["--help".into()],
            stdin: None,
        };
        let output = entry
            .function
            .execute(invocation, context, cancellation)
            .await;
        if output.exit_code != 0 {
            return Err(CommandError::new(output.stderr).with_exit_code(output.exit_code));
        }
        Ok(output.stdout)
    }
}

impl BashFunction for PsaHelp {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: PSA_HELP.into(),
            summary: "List these commands, or show one command's help".into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_bash_execute!(PsaHelpArgs, String, execute_typed);
}

/// One line per command: its name, padded, and its summary.
pub(crate) fn format_listing(functions: &[BashFunctionEntry]) -> String {
    let definitions: Vec<_> = functions
        .iter()
        .map(|entry| entry.function.definition())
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
