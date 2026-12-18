use super::{ExecutionMode, ToolSystemPrompt};
use crate::{
    agent_functions::{AgentFunction, FunctionError, ToolSurface, ToolText},
    codemode_functions::AgentCodeModeHost,
};
use llm_api::api::ToolDefinition;
use psa::api::{
    ToolId,
    events::{EventType, FunctionCall},
};
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_codemode::MontyEngine;
use psa_store::{NewEvent, PrivateEvent};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeModeArgs {
    /// Python code to execute in the agent's persistent REPL.
    code: String,
}

pub struct CodeMode {
    engine: Arc<MontyEngine>,
}

impl CodeMode {
    pub(crate) fn new(engine: Arc<MontyEngine>) -> Self {
        Self { engine }
    }

    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<CodeModeArgs>("codemode", DESCRIPTION, Some(false))
    }
}

const DESCRIPTION: &str = "Execute Python in a persistent sandboxed REPL. Use print() for output, await async functions, and call prior_results() without await.";

/// A tool only: CodeMode cannot call itself, and bash has no REPL.
impl AgentFunction for CodeMode {
    type Input = CodeModeArgs;
    /// A script error flags the result as an error; its text is the traceback.
    type Output = ToolText;

    fn id(&self) -> ToolId {
        ToolId::CodeMode
    }

    fn name(&self) -> &'static str {
        "codemode"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(12)
    }

    async fn execute(
        &self,
        arguments: CodeModeArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<ToolText, FunctionError> {
        let host = AgentCodeModeHost::new(context);
        let result = self
            .engine
            .execute(&arguments.code, &host, &mut cancellation)
            .await;
        let calls = host.take_calls();
        record_calls(context, calls).await;

        // Saved with the result: the REPL state the next call resumes from,
        // and the full output prior_results returns.
        if let Some(snapshot) = result.snapshot {
            context.stage_private_event(PrivateEvent::CodeModeSnapshot(snapshot))?;
        }
        if let Some(saved) = result.saved_text {
            context.stage_private_event(PrivateEvent::CodeModeOutput(saved))?;
        }
        Ok(ToolText {
            text: result.text,
            error: result.error,
        })
    }
}

/// Record the run's function calls, linked to this codemode call, ahead of its result.
async fn record_calls(context: &mut AgentContext<'_>, calls: Vec<FunctionCall>) {
    if calls.is_empty() {
        return;
    }
    let events: Vec<_> = calls
        .into_iter()
        .map(|call| NewEvent::new(EventType::FunctionCall(call)))
        .collect();
    if let Err(error) = context.save_events(&events).await {
        tracing::warn!(%error, "could not record codemode function calls");
    }
}

impl ToolSurface for CodeMode {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some(concat!(
                "Runs a restricted Python subset (not full CPython) in a persistent REPL: variables, functions, and imports persist between calls. ",
                "Python's own filesystem and network access is disabled; use the functions in <codemode_functions> for external work. ",
                "globals(), dir(), vars(), and __import__() are unavailable.\n\n",
                "Use print() for output; final expressions aren't displayed. Output over 12,000 characters is middle-truncated in what you see, but prior_results returns it in full. ",
                "Call those functions with keyword arguments, awaiting the async ones; they return their stub's type (result objects print as the tool's text) and raise RuntimeError on failure. ",
                "Use asyncio.gather for independent calls, and finish all awaits before the code ends.\n\n",
                "Limits per call: 60s of Python execution (time spent inside functions doesn't count), 660s total, 64 MiB memory, and 16 MiB of saved REPL state. ",
                "If the code raises, REPL changes made before the error are kept; after a timeout, cancellation, or limit error the REPL state is unchanged. ",
                "Effects of functions, such as file writes or commands, are never rolled back."
            ).into()),
            rules: vec![concat!(
                "When codemode output is truncated, read the rest with prior_results instead of rerunning: slice, search, or compute a short excerpt before printing, ",
                "e.g. print(prior_results(-1)[6000:18000]). Never repeat side effects just to recover output."
            ).into(), "If the codemode REPL gets into a bad state, call the reset_codemode tool (it is not a Python function). It clears Python variables only, not history or external effects.".into()],
        }
    }

    fn execution_mode(&self) -> ExecutionMode {
        ExecutionMode::Sequential
    }
}

#[cfg(test)]
#[path = "../tests/tools/codemode/worker_tests/mod.rs"]
mod worker_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codemode_functions::{CodeModeFunction, prior_results::PriorResults},
        tools::Tool,
    };
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    impl CodeMode {
        fn system_prompt_for_test(&self) -> ToolSystemPrompt {
            Tool::system_prompt(self)
        }
    }

    #[test]
    fn typed_arguments_require_only_code() {
        assert!(parse_tool_arguments::<CodeModeArgs>(json!({"code": "print(1)"})).is_ok());
        for value in [
            json!({}),
            json!({"code": null}),
            json!({"code": 1}),
            json!({"code": "x", "extra": true}),
        ] {
            assert!(parse_tool_arguments::<CodeModeArgs>(value).is_err());
        }
    }

    #[test]
    fn definition_describes_essential_calling_conventions() {
        let description = CodeMode::definition().description;
        for guidance in [
            "persistent sandboxed REPL",
            "print() for output",
            "await async functions",
            "prior_results() without await",
        ] {
            assert!(description.contains(guidance), "missing: {guidance}");
        }
        assert!(description.split_whitespace().count() <= 40);
    }

    #[test]
    fn system_prompt_keeps_essential_guidance_compact() {
        let prompt = CodeMode {
            engine: Arc::new(MontyEngine::new("monty")),
        }
        .system_prompt_for_test();
        let directions = prompt.tools.unwrap();
        for guidance in [
            "not full CPython",
            "persistent REPL",
            "filesystem and network access is disabled",
            "use the functions in <codemode_functions> for external work",
            "globals(), dir(), vars(), and __import__() are unavailable",
            "print() for output; final expressions aren't displayed",
            "middle-truncated in what you see",
            "prior_results returns it in full",
            "keyword arguments, awaiting the async ones",
            "print as the tool's text) and raise RuntimeError",
            "asyncio.gather",
            "finish all awaits",
            "60s of Python execution",
            "660s total",
            "64 MiB memory",
            "16 MiB of saved REPL state",
            "REPL changes made before the error are kept",
            "the REPL state is unchanged",
            "never rolled back",
        ] {
            assert!(directions.contains(guidance), "missing: {guidance}");
        }
        let words = directions.split_whitespace().count()
            + prompt
                .rules
                .iter()
                .map(|rule| rule.split_whitespace().count())
                .sum::<usize>();
        assert!(words <= 240, "codemode prompt grew to {words} words");
        assert!(!directions.contains("sleep"));
        assert!(!directions.contains("Supported stdlib imports"));
        assert!(!directions.contains("await prior_results"));
        assert!(!directions.contains("Monty"));
        assert!(!directions.contains("checkpoint"));
    }

    #[test]
    fn rules_recommend_prior_results_for_truncated_output() {
        let prompt = CodeMode {
            engine: Arc::new(MontyEngine::new("monty")),
        }
        .system_prompt_for_test();
        assert_eq!(prompt.rules.len(), 2);
        let rule = &prompt.rules[0];
        for guidance in [
            "When codemode output is truncated, read the rest with prior_results",
            "slice, search, or compute a short excerpt before printing",
            "print(prior_results(-1)[6000:18000])",
            "Never repeat side effects",
        ] {
            assert!(rule.contains(guidance), "missing: {guidance}");
        }
    }

    #[test]
    fn rules_recommend_native_reset_for_bad_codemode_state() {
        let prompt = CodeMode {
            engine: Arc::new(MontyEngine::new("monty")),
        }
        .system_prompt_for_test();
        let rule = &prompt.rules[1];
        assert!(rule.contains("If the codemode REPL gets into a bad state"));
        assert!(rule.contains("call the reset_codemode tool (it is not a Python function)"));
        assert!(rule.contains("clears Python variables only, not history or external effects"));
    }

    #[test]
    fn codemode_is_scheduled_sequentially() {
        let tool = CodeMode {
            engine: Arc::new(MontyEngine::new("monty")),
        };
        assert_eq!(Tool::execution_mode(&tool), ExecutionMode::Sequential);
    }

    #[test]
    fn prior_results_schema_keeps_defaulted_index() {
        let function = PriorResults;
        let definition = function.definition();
        let schema = definition.parameters.as_value();
        assert_eq!(definition.name, "prior_results");
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["index"]["type"], "integer");
        assert_eq!(schema["properties"]["index"]["default"], -1);
        assert!(schema.get("$schema").is_none());
        assert!(schema.get("title").is_none());
        assert!(
            schema
                .get("required")
                .is_none_or(|required| required == &json!([]))
        );
    }
}
