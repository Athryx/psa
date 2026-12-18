//! Exposes an agent's installed codemode functions and checkpoints to the engine.

use super::CodeModeError;
use psa::api::events::{FunctionCall, FunctionSurface};
use psa_agents::{
    agent_context::AgentContext,
    cancellation::Cancellation,
    function_calls::{new_function_call_id, recorded_text},
};
use psa_codemode::{
    CodeModeHost, HostFunction,
    result_classes::{self, ResultWrapper},
};
use psa_store::{PrivateEvent, PrivateEventKind};
use serde_json::Value;
use std::{sync::Mutex, time::Instant};

pub(crate) struct AgentCodeModeHost<'c, 'a> {
    context: &'c AgentContext<'a>,
    /// Function calls made during the run, for the tool to record.
    calls: Mutex<Vec<FunctionCall>>,
}

impl<'c, 'a> AgentCodeModeHost<'c, 'a> {
    pub(crate) fn new(context: &'c AgentContext<'a>) -> Self {
        Self {
            context,
            calls: Mutex::default(),
        }
    }

    /// The function calls made so far, in the order they finished.
    pub(crate) fn take_calls(&self) -> Vec<FunctionCall> {
        std::mem::take(&mut self.calls.lock().expect("calls poisoned"))
    }
}

impl CodeModeHost for AgentCodeModeHost<'_, '_> {
    async fn load_snapshot(&self) -> Result<Option<Vec<u8>>, String> {
        let event = self
            .context
            .load_latest_private_event(PrivateEventKind::CodeModeSnapshot)
            .await
            .map_err(|error| error.to_string())?;
        Ok(event.and_then(|event| match event {
            PrivateEvent::CodeModeSnapshot(bytes) => Some(bytes),
            _ => None,
        }))
    }

    fn prelude(&self) -> Option<String> {
        let results: Vec<_> = self
            .context
            .codemode_functions()
            .iter()
            .filter_map(|function| {
                let result = function.codemode_result_type()?;
                Some((function.definition().name, result))
            })
            .collect();
        result_classes::build_result_prelude(results.iter().map(|(function, result)| {
            ResultWrapper {
                function,
                class: &result.name,
                schema: result.schema.as_value(),
            }
        }))
    }

    fn functions(&self) -> Vec<HostFunction> {
        self.context
            .codemode_functions()
            .iter()
            .map(|function| function.host_function())
            .collect()
    }

    async fn call(
        &self,
        name: &str,
        arguments: Value,
        cancellation: Cancellation,
    ) -> Result<Value, CodeModeError> {
        let function = self
            .context
            .codemode_functions()
            .iter()
            .find(|function| function.definition().name == name)
            .ok_or_else(|| CodeModeError::runtime(format!("name '{name}' is not defined")))?;
        let function_call_id = new_function_call_id();
        let mut child = self
            .context
            .child_invocation()
            .ok_or_else(|| CodeModeError::runtime("Nested invocation unavailable"))?
            .with_function_call_id(function_call_id.clone());

        let started = Instant::now();
        let result = function
            .execute(arguments.clone(), &mut child, cancellation)
            .await;
        let (output, error) = match &result {
            Ok(Value::String(text)) => (recorded_text(text), String::new()),
            Ok(value) => (recorded_text(&value.to_string()), String::new()),
            Err(error) => (
                String::new(),
                recorded_text(&format!("{}: {}", error.exception_type, error.message)),
            ),
        };
        let call = FunctionCall {
            surface: FunctionSurface::CodeMode,
            tool_call_id: self.context.tool_call_id().map(str::to_owned),
            bash_session: None,
            function_call_id: Some(function_call_id),
            function_id: Some(function.id()),
            name: name.to_owned(),
            arguments,
            output,
            failed: result.is_err(),
            error,
            exit_code: None,
            duration: started.elapsed(),
        };
        self.calls.lock().expect("calls poisoned").push(call);
        result
    }
}
