//! The low-level surface traits, implemented for agent functions.

use super::{
    AgentFunction, BashSurface, CANCELLED, CodeModeSurface, FunctionError, FunctionErrorKind,
    IntoPython, IntoToolResult, PythonType, ToolSurface, outputs::CommandInput,
};
use crate::{
    agent_context::AgentContext,
    bash_functions::{
        BashFunction, BashFunctionDefinition, BashInvocation, BashOutput, CommandError,
        CommandOutput, OutputFormat, parse_command_line, render_command_result,
    },
    cancellation::Cancellation,
    codemode_functions::{
        CodeModeError, CodeModeFunction, CodeModeFunctionResult, parse_codemode_arguments,
    },
    prompts,
    tools::{CodeModeResultType, ExecutionMode, Tool, ToolId, ToolOutput, ToolSystemPrompt},
};
use futures_util::future::BoxFuture;
use llm_api::api::{ToolDefinition, parse_tool_arguments};
use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::time::Duration;

/// The definition tools and CodeMode share: name, description and the
/// argument schema.
fn definition<F: AgentFunction>(function: &F, strict: Option<bool>) -> ToolDefinition
where
    F::Input: JsonSchema,
{
    let mut definition =
        ToolDefinition::for_type::<F::Input>(function.name(), function.description(), strict);
    if let Some(parameters) = function.parameters() {
        definition.parameters = parameters;
    }
    definition
}

impl<F> Tool for F
where
    F: ToolSurface,
    F::Input: DeserializeOwned + JsonSchema,
    F::Output: IntoToolResult,
{
    fn id(&self) -> ToolId {
        AgentFunction::id(self)
    }

    fn definition(&self) -> ToolDefinition {
        definition(self, self.strict())
    }

    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSurface::system_prompt(self)
    }

    fn execution_mode(&self) -> ExecutionMode {
        ToolSurface::execution_mode(self)
    }

    fn cancellation_timeout(&self) -> Duration {
        AgentFunction::cancellation_timeout(self)
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: &'a mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return ToolOutput::error(prompts::tool_interrupted());
            }
            let input = match parse_tool_arguments::<F::Input>(arguments) {
                Ok(input) => input,
                Err(error) => {
                    return ToolOutput::error(prompts::tool_argument_error(&error.to_string()));
                }
            };

            match AgentFunction::execute(self, input, context, cancellation).await {
                Ok(output) => {
                    let result = output.into_tool_result();
                    let content = prompts::text(result.text);
                    if result.error {
                        ToolOutput::error(content)
                    } else {
                        ToolOutput::success(content)
                    }
                }
                Err(error) if error.kind == FunctionErrorKind::Cancelled => {
                    if error.message == CANCELLED {
                        ToolOutput::error(prompts::tool_interrupted())
                    } else {
                        ToolOutput::error(prompts::text(error.message))
                    }
                }
                Err(error) => ToolOutput::error(prompts::text(error.message)),
            }
        })
    }
}

impl<F> CodeModeFunction for F
where
    F: CodeModeSurface,
    F::Input: DeserializeOwned + JsonSchema,
    F::Output: IntoPython,
{
    fn id(&self) -> ToolId {
        AgentFunction::id(self)
    }

    /// A function that is not async says so, since scripts tend to await calls.
    fn definition(&self) -> ToolDefinition {
        let mut definition = definition(self, None);
        if !CodeModeSurface::is_async(self) {
            definition.description.push_str(" Not async; do not await.");
        }
        definition
    }

    fn cancellation_timeout(&self) -> Duration {
        AgentFunction::cancellation_timeout(self)
    }

    fn is_async(&self) -> bool {
        CodeModeSurface::is_async(self)
    }

    fn positional_field(&self) -> Option<&'static str> {
        CodeModeSurface::positional_field(self)
    }

    fn return_annotation(&self) -> &'static str {
        match F::Output::python_type() {
            PythonType::Annotation(annotation) => annotation,
            PythonType::ResultClass(_) => "object",
        }
    }

    fn codemode_result_type(&self) -> Option<CodeModeResultType> {
        match F::Output::python_type() {
            PythonType::Annotation(_) => None,
            PythonType::ResultClass(class) => Some(class),
        }
    }

    fn execute<'a>(
        &'a self,
        arguments: Value,
        context: &'a mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> BoxFuture<'a, CodeModeFunctionResult> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(CodeModeError::runtime(CANCELLED));
            }
            let input = parse_codemode_arguments::<F::Input>(arguments)?;

            AgentFunction::execute(self, input, context, cancellation)
                .await
                .map(IntoPython::into_python)
                .map_err(|error| CodeModeError {
                    exception_type: error.exception_type().into(),
                    message: error.message,
                })
        })
    }
}

impl<F> BashFunction for F
where
    F: BashSurface,
    F::Input: CommandInput,
    F::Output: CommandOutput,
{
    fn id(&self) -> ToolId {
        AgentFunction::id(self)
    }

    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: self.command_name(),
            summary: self.summary(),
            description: self.description(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        AgentFunction::cancellation_timeout(self)
    }

    fn execute<'a>(
        &'a self,
        invocation: BashInvocation,
        context: &'a mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> BoxFuture<'a, BashOutput> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return BashOutput::failure(format!("{CANCELLED}\n"), 130);
            }
            let definition = BashFunction::definition(self);
            let parsed = parse_command::<F>(&definition, invocation);
            let (input, format) = match parsed {
                Ok(parsed) => parsed,
                Err(output) => return output,
            };

            let result = match input {
                Ok(input) => AgentFunction::execute(self, input, context, cancellation).await,
                Err(error) => Err(error),
            };
            let result = result.map_err(|error| command_error(&definition.name, error));
            render_command_result(result, format)
        })
    }
}

/// The command line as the function's input, or the help or usage text to print.
fn parse_command<F: BashSurface>(
    definition: &BashFunctionDefinition,
    invocation: BashInvocation,
) -> Result<(Result<F::Input, FunctionError>, OutputFormat), BashOutput>
where
    F::Input: CommandInput,
    F::Output: CommandOutput,
{
    let (args, format) = parse_command_line::<<F::Input as CommandInput>::Args, F::Output>(
        definition,
        &invocation.args,
    )?;
    Ok((F::Input::from_command(args, invocation.stdin), format))
}

/// A command's error on stderr, prefixed with its name as programs do.
fn command_error(command: &str, error: FunctionError) -> CommandError {
    CommandError::new(format!("{command}: {}", error.message)).with_exit_code(error.exit_code())
}
