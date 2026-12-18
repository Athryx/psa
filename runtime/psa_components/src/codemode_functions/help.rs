//! `help`: returns the stub of any installed codemode function, including those
//! kept out of the system prompt.

use std::time::Duration;

use llm_api::api::ToolDefinition;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{CodeModeError, CodeModeFunction, CodeModeFunctionResult, typed_codemode_execute};
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_codemode::python_stub::PythonStub;

/// A low-level function rather than an agent function: it raises `NameError`.
pub struct Help;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct HelpArgs {
    /// Function to describe. Omit to list every function with a one-line summary.
    #[serde(default)]
    pub(super) name: Option<String>,
}

impl Help {
    async fn execute_typed(
        &self,
        arguments: HelpArgs,
        context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        let functions = context.codemode_functions();
        let Some(name) = arguments.name else {
            return Ok(Value::String(format_function_list(functions)));
        };

        let function = functions
            .iter()
            .find(|function| function.definition().name == name)
            .ok_or_else(|| CodeModeError {
                exception_type: "NameError".into(),
                message: format!("No codemode function named '{name}'. Call help() to list them."),
            })?;
        Ok(Value::String(format_stub(function.python_stub())))
    }
}

impl CodeModeFunction for Help {
    fn id(&self) -> ToolId {
        ToolId::CodeModeHelp
    }

    fn positional_field(&self) -> Option<&'static str> {
        Some("name")
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::for_type::<HelpArgs>(
            "help",
            "Return the Python stub and documentation of a codemode function, or list all functions when name is omitted. Not async; do not await.",
            None,
        )
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(HelpArgs, execute_typed);
}

/// Referenced `TypedDict` classes first, as in the system prompt section.
pub(crate) fn format_stub(stub: PythonStub) -> String {
    let mut parts: Vec<String> = stub.classes.into_iter().collect();
    parts.push(stub.function);
    parts.join("\n\n")
}

fn format_function_list(functions: &[Box<dyn CodeModeFunction>]) -> String {
    functions
        .iter()
        .map(|function| {
            let definition = function.definition();
            let summary = definition.description.lines().next().unwrap_or_default();
            format!("{}: {summary}", definition.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codemode_functions::ToolFunction;

    #[test]
    fn stub_matches_prompt_rendering_and_list_summarizes_each_function() {
        let entries: [Box<dyn CodeModeFunction>; 2] = [
            Box::new(Help),
            Box::new(ToolFunction::new(crate::bundles::testing::test_tool(
                "noop",
                psa::api::ToolId::Edit,
            ))),
        ];
        let stub = format_stub(entries[1].python_stub());
        assert!(stub.starts_with("async def noop("));

        let list = format_function_list(&entries);
        assert_eq!(list.lines().count(), 2);
        assert!(list.starts_with("help: "));
        assert!(list.contains("\nnoop: "));
    }
}
