//! Commands agents call from their bash sessions, served by the server.
//!
//! Bundles install [`BashFunction`]s with `Installer::add_bash_function`. A bash
//! session that exposes them registers a scope in [`BashScopes`] and passes the
//! scope to its probe, which links the commands into a directory on the
//! session's `PATH`. Invoking one sends `InvokeCommand` back over the probe
//! connection; [`serve_probe_request`] runs the function outside the agent loop,
//! so commands work while the agent infers or runs other tools, and records the
//! call as a `FunctionCall` event linked to the bash tool call.
//!
//! A command gets the same `AgentContext` as a tool, with a snapshot loaded
//! when it is called. Its saves go through the runtime, and [`BashCall`] says
//! where it ran.
//!
//! The low-level interface takes argument strings and returns text and an exit
//! code. Most commands are agent functions with
//! [`BashSurface`](crate::agent_functions::BashSurface), which add clap
//! parsing, `--help`, and an optional `--json` output mode chosen by the
//! [`CommandOutput`] they return; [`parse_command_line`] and
//! [`render_command_result`] do the same for a direct implementation.

mod context;
mod scopes;
mod serve;

pub use context::BashCall;
pub use scopes::{BashScopes, ScopeGuard, ScopeRegistration};
pub use serve::serve_probe_request;

use crate::{agent_context::AgentContext, cancellation::Cancellation, tools::ToolId};
use futures_util::future::BoxFuture;
use std::time::Duration;

/// A command as documented to the agent: its name and one-line summary in
/// the command listing, and its full description in `--help`.
#[derive(Debug, Clone)]
pub struct BashFunctionDefinition {
    pub name: String,
    pub summary: String,
    /// Shown by `--help` below the summary; empty when the summary says it all.
    pub description: String,
}

/// What a process passed when it invoked a command.
#[derive(Debug, Clone, Default)]
pub struct BashInvocation {
    /// Arguments, excluding the command name.
    pub args: Vec<String>,
    /// Input piped or redirected into the command; `None` when it read the
    /// session's own input or a terminal.
    pub stdin: Option<Vec<u8>>,
}

/// What a command printed and how it exited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl BashOutput {
    pub fn success(stdout: impl Into<String>) -> Self {
        Self {
            stdout: stdout.into(),
            stderr: String::new(),
            exit_code: 0,
        }
    }

    pub fn failure(stderr: impl Into<String>, exit_code: i32) -> Self {
        Self {
            stdout: String::new(),
            stderr: stderr.into(),
            exit_code,
        }
    }
}

/// A command agents call from their bash sessions.
///
/// Most commands are [`AgentFunction`](crate::agent_functions::AgentFunction)s
/// with [`BashSurface`](crate::agent_functions::BashSurface); implement this
/// trait directly only for what an agent function cannot express.
pub trait BashFunction: Send + Sync + 'static {
    /// The function's identity, shared with its other surfaces.
    fn id(&self) -> ToolId;
    fn definition(&self) -> BashFunctionDefinition;
    fn cancellation_timeout(&self) -> Duration;
    fn execute<'a>(
        &'a self,
        invocation: BashInvocation,
        context: &'a mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> BoxFuture<'a, BashOutput>;
}

/// Installed commands, shared between a worker and its invocations.
pub type BashFunctions = std::sync::Arc<[Box<dyn BashFunction>]>;

/// A typed command's failure: printed to stderr with its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    pub message: String,
    pub exit_code: i32,
}

impl CommandError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }

    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = exit_code;
        self
    }
}

impl From<String> for CommandError {
    fn from(message: String) -> Self {
        Self::new(message)
    }
}

impl From<&str> for CommandError {
    fn from(message: &str) -> Self {
        Self::new(message)
    }
}

/// A typed command's result. Text suits reading and tools such as grep, sed,
/// and awk; JSON suits jq. A command whose output sets `JSON` accepts `--json`.
pub trait CommandOutput {
    /// Whether the command accepts `--json`.
    const JSON: bool;

    fn render_text(&self) -> String;

    /// The command's exit code for this result; a result may report a
    /// failure, such as a check that did not pass, without being an error.
    fn exit_code(&self) -> i32 {
        0
    }

    /// Only called when `JSON` is true.
    fn render_json(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
}

impl CommandOutput for String {
    const JSON: bool = false;

    fn render_text(&self) -> String {
        self.clone()
    }
}

/// Output that is a serializable value: pretty JSON as text, and with `--json`.
/// Implement [`CommandOutput`] directly to print something friendlier as text.
pub struct Json<T>(pub T);

impl<T: serde::Serialize> CommandOutput for Json<T> {
    const JSON: bool = true;

    fn render_text(&self) -> String {
        serde_json::to_string_pretty(&self.0).unwrap_or_default()
    }

    fn render_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}

/// How a typed command prints its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Text,
    Json,
}

const JSON_FLAG: &str = "__psa_json";

/// Parse a typed command's arguments. Help is printed to stdout with exit code
/// 0, and usage errors to stderr with exit code 2, as clap programs do.
pub fn parse_command_line<A, O>(
    definition: &BashFunctionDefinition,
    args: &[String],
) -> Result<(A, OutputFormat), BashOutput>
where
    A: clap::Args,
    O: CommandOutput,
{
    let mut command = clap::Command::new(definition.name.clone())
        .about(definition.summary.clone())
        .color(clap::ColorChoice::Never)
        .disable_version_flag(true);
    if let Some(long_about) = long_about(definition) {
        command = command.long_about(long_about);
    }
    command = A::augment_args(command);
    if O::JSON {
        command = command.arg(
            clap::Arg::new(JSON_FLAG)
                .long("json")
                .action(clap::ArgAction::SetTrue)
                .help("Print the result as JSON"),
        );
    }

    let argv = std::iter::once(definition.name.as_str()).chain(args.iter().map(String::as_str));
    let matches = command
        .try_get_matches_from(argv)
        .map_err(render_clap_error)?;
    let format = if O::JSON && matches.get_flag(JSON_FLAG) {
        OutputFormat::Json
    } else {
        OutputFormat::Text
    };
    let arguments = A::from_arg_matches(&matches).map_err(render_clap_error)?;
    Ok((arguments, format))
}

/// `--help`'s text above the arguments: the summary, then the description,
/// once when the description begins with the summary.
fn long_about(definition: &BashFunctionDefinition) -> Option<String> {
    let description = definition.description.trim();
    if description.is_empty() || description == definition.summary {
        return None;
    }
    if description.starts_with(definition.summary.trim_end_matches('.')) {
        return Some(description.to_owned());
    }
    Some(format!("{}\n\n{description}", definition.summary))
}

fn render_clap_error(error: clap::Error) -> BashOutput {
    let text = error.render().to_string();
    match error.kind() {
        clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion => {
            BashOutput::success(text)
        }
        _ => BashOutput::failure(text, 2),
    }
}

/// Print a typed command's result in the requested format.
pub fn render_command_result<O: CommandOutput>(
    result: Result<O, CommandError>,
    format: OutputFormat,
) -> BashOutput {
    match result {
        Ok(output) => {
            let mut text = match format {
                OutputFormat::Text => output.render_text(),
                OutputFormat::Json => output.render_json().to_string(),
            };
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            BashOutput {
                stdout: text,
                stderr: String::new(),
                exit_code: output.exit_code(),
            }
        }
        Err(error) => {
            let mut message = error.message;
            if !message.ends_with('\n') {
                message.push('\n');
            }
            BashOutput::failure(message, error.exit_code)
        }
    }
}

#[cfg(test)]
#[path = "../tests/bash_functions/tests.rs"]
mod tests;
