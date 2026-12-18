//! One typed function offered on any of the agent's three surfaces.
//!
//! An [`AgentFunction`] takes a typed input and returns a typed output or a
//! [`FunctionError`]. A marker trait per surface opts it in and holds that
//! surface's own options: [`ToolSurface`] makes it a model-facing [`Tool`],
//! [`CodeModeSurface`] a [`CodeModeFunction`] scripts call, and
//! [`BashSurface`] a [`BashFunction`] command. The low-level traits are
//! implemented for it automatically when its input and output convert to
//! that surface's forms (see [`IntoToolResult`], [`IntoPython`],
//! [`CommandInput`] and [`CommandOutput`]).
//!
//! Each surface still needs its own registration with the `Installer`, so a
//! function appears only where its bundle puts it.
//!
//! [`Tool`]: crate::tools::Tool
//! [`CodeModeFunction`]: crate::codemode_functions::CodeModeFunction
//! [`BashFunction`]: crate::bash_functions::BashFunction

mod outputs;
mod surfaces;

pub use crate::bash_functions::{CommandOutput, Json};
pub use outputs::{
    CommandInput, Failure, IntoPython, IntoToolResult, PythonType, ResultClass, StructuredOutput,
    ToolText,
};

use crate::{
    agent_context::AgentContext,
    cancellation::Cancellation,
    tools::{ExecutionMode, ToolId, ToolSystemPrompt},
};
use std::{future::Future, time::Duration};

/// A function the agent calls as a tool, from CodeMode, or as a command.
pub trait AgentFunction: Send + Sync + 'static {
    type Input: Send;
    type Output: Send;

    /// The same on every surface, and recorded with every call.
    fn id(&self) -> ToolId;

    /// snake_case; bash uses it with `-` for `_` unless it names its command.
    fn name(&self) -> &'static str;

    /// Full description: the tool schema's, the CodeMode stub's docstring,
    /// and the longer text of a command's `--help`.
    fn description(&self) -> String;

    /// One line: the bash command listing and the top of `--help`.
    fn summary(&self) -> String {
        first_sentence(&self.description())
    }

    fn cancellation_timeout(&self) -> Duration;
    /// The argument schema tools and CodeMode show, for one that depends on
    /// how this instance was configured, such as choices narrowed to what is
    /// installed. `None` uses the schema of `Input`, which must still parse
    /// whatever this schema admits.
    fn parameters(&self) -> Option<llm_api::api::ToolSchema> {
        None
    }

    fn execute(
        &self,
        input: Self::Input,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> impl Future<Output = Result<Self::Output, FunctionError>> + Send;
}

/// Offer the function as a model-facing tool.
pub trait ToolSurface: AgentFunction {
    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Parallel
    }

    /// Additional system-prompt guidance, independent of the API tool schema.
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt::default()
    }

    /// The API's strict schema mode.
    fn strict(&self) -> Option<bool> {
        Some(false)
    }
}

/// Offer the function to CodeMode scripts.
pub trait CodeModeSurface: AgentFunction {
    /// Async functions return Python futures, so scripts can run them
    /// concurrently; plain lookups return values directly.
    fn is_async(&self) -> bool {
        false
    }

    /// A field that may also be passed as the single positional argument.
    fn positional_field(&self) -> Option<&'static str> {
        None
    }
}

/// Offer the function as a command in the agent's bash sessions.
pub trait BashSurface: AgentFunction {
    fn command_name(&self) -> String {
        self.name().replace('_', "-")
    }
}

/// Why a call failed. The message is what the agent sees on every surface;
/// the kind chooses the form: an error result, an exception type, an exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionError {
    pub kind: FunctionErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionErrorKind {
    /// The arguments do not fit the input: `TypeError`, exit 2.
    InvalidArguments,
    /// An argument has the right type but an unacceptable value: `ValueError`, exit 2.
    InvalidValue,
    /// The call could not do its work: `RuntimeError`, exit 1.
    Failed,
    /// The call was cancelled before it finished: `RuntimeError`, exit 130.
    Cancelled,
}

/// The message of [`FunctionError::cancelled`]; tools show their interrupted
/// notice in its place.
const CANCELLED: &str = "Execution cancelled";

impl FunctionError {
    pub fn new(kind: FunctionErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn invalid_arguments(message: impl Into<String>) -> Self {
        Self::new(FunctionErrorKind::InvalidArguments, message)
    }

    pub fn invalid_value(message: impl Into<String>) -> Self {
        Self::new(FunctionErrorKind::InvalidValue, message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new(FunctionErrorKind::Failed, message)
    }

    pub fn cancelled() -> Self {
        Self::new(FunctionErrorKind::Cancelled, CANCELLED)
    }

    /// The exit code a command fails with.
    pub fn exit_code(&self) -> i32 {
        match self.kind {
            FunctionErrorKind::InvalidArguments | FunctionErrorKind::InvalidValue => 2,
            FunctionErrorKind::Failed => 1,
            FunctionErrorKind::Cancelled => 130,
        }
    }

    /// The Python exception type CodeMode raises.
    pub fn exception_type(&self) -> &'static str {
        match self.kind {
            FunctionErrorKind::InvalidArguments => "TypeError",
            FunctionErrorKind::InvalidValue => "ValueError",
            FunctionErrorKind::Failed | FunctionErrorKind::Cancelled => "RuntimeError",
        }
    }
}

impl std::fmt::Display for FunctionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for FunctionError {}

/// A failure, so `?` works on the many operations that report a message.
impl From<String> for FunctionError {
    fn from(message: String) -> Self {
        Self::failed(message)
    }
}

impl From<&str> for FunctionError {
    fn from(message: &str) -> Self {
        Self::failed(message)
    }
}

/// Text up to and including the first sentence's full stop, or its first line.
pub fn first_sentence(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default();
    let end = line
        .match_indices(". ")
        .map(|(index, _)| index + 1)
        .next()
        .unwrap_or(line.len());
    line[..end].to_owned()
}

#[cfg(test)]
#[path = "../tests/agent_functions/tests.rs"]
mod tests;
