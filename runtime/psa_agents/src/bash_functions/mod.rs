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
//! The low-level interface takes argument strings and returns text and an exit
//! code. [`typed_bash_execute!`] adds clap parsing, `--help`, and an optional
//! `--json` output mode chosen by the [`CommandOutput`] the function returns.

mod context;
mod scopes;
mod serve;

pub use context::BashFunctionContext;
pub use scopes::{BashScopes, ScopeGuard, ScopeRegistration};
pub use serve::serve_probe_request;

use crate::cancellation::Cancellation;
use futures_util::future::BoxFuture;
use std::time::Duration;

/// Name and one-line summary of a command, as listed to the agent.
#[derive(Debug, Clone)]
pub struct BashFunctionDefinition {
    pub name: String,
    pub summary: String,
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

pub trait BashFunction: Send + Sync + 'static {
    fn definition(&self) -> BashFunctionDefinition;
    fn cancellation_timeout(&self) -> Duration;
    fn execute<'a>(
        &'a self,
        invocation: BashInvocation,
        context: &'a BashFunctionContext,
        cancellation: Cancellation,
    ) -> BoxFuture<'a, BashOutput>;
}

/// An installed command.
pub struct BashFunctionEntry {
    pub function: Box<dyn BashFunction>,
}

impl BashFunctionEntry {
    pub fn name(&self) -> String {
        self.function.definition().name
    }
}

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
            BashOutput::success(text)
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

/// Generate [`BashFunction::execute`] for a typed command. The named async
/// method takes the parsed `clap::Args` struct, the piped input, the context,
/// and cancellation, and returns `Result<$output, CommandError>`.
#[macro_export]
macro_rules! typed_bash_execute {
    ($arguments:ty, $output:ty, $execute_typed:ident) => {
        fn execute<'a>(
            &'a self,
            invocation: $crate::bash_functions::BashInvocation,
            context: &'a $crate::bash_functions::BashFunctionContext,
            mut cancellation: $crate::cancellation::Cancellation,
        ) -> $crate::__private::BoxFuture<'a, $crate::bash_functions::BashOutput> {
            Box::pin(async move {
                if cancellation.is_cancelled() {
                    return $crate::bash_functions::BashOutput::failure(
                        "Execution cancelled\n",
                        130,
                    );
                }
                let definition = $crate::bash_functions::BashFunction::definition(self);
                let (arguments, format) = match $crate::bash_functions::parse_command_line::<
                    $arguments,
                    $output,
                >(&definition, &invocation.args)
                {
                    Ok(parsed) => parsed,
                    Err(output) => return output,
                };
                let result: Result<$output, $crate::bash_functions::CommandError> = self
                    .$execute_typed(arguments, invocation.stdin, context, cancellation)
                    .await;
                $crate::bash_functions::render_command_result(result, format)
            })
        }
    };
}

pub use crate::typed_bash_execute;

#[cfg(test)]
#[path = "../tests/bash_functions/tests.rs"]
mod tests;
