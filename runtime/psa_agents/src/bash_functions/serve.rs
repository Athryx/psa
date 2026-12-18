//! Runs commands that probes forward from bash sessions.

use super::{BashCall, BashFunction, BashInvocation, BashOutput, ScopeRegistration};
use crate::{
    agent_context::{AgentContext, InvocationSnapshot},
    cancellation::Cancellation,
    function_calls::{new_function_call_id, recorded_text},
    runtime_handle::RuntimeHandle,
};
use psa::api::{
    ProbeId,
    events::{EventType, FunctionCall, FunctionSurface},
    probes::{Event, ExitStatus, Operation},
};
use psa_shared::probe_transport::{Call, ProbeError};
use psa_store::{EventBatchItem, NewEvent, PrivateEvent};
use std::time::Instant;

/// Largest input a command accepts on stdin.
const MAX_STDIN_BYTES: usize = 64 * 1024 * 1024;

/// Serve one operation the probe started. Only `InvokeCommand` is accepted.
/// The call ends with the command's output and exit code, or with
/// `command_unavailable` when the caller's scope does not offer the command.
pub async fn serve_probe_request(
    runtime: RuntimeHandle,
    probe_id: ProbeId,
    operation: Operation,
    mut call: Call,
) {
    let Operation::InvokeCommand {
        scope,
        name,
        args,
        cwd,
        stdin,
    } = operation
    else {
        let _ = call
            .sender
            .finish(Event::Error {
                code: "unsupported_operation".into(),
                message: "the server accepts only command invocations from probes".into(),
            })
            .await;
        return;
    };

    let registration = runtime.bash_scopes().lookup(probe_id, &scope);
    let Some(registration) = registration.filter(|scope| offers(scope, &name)) else {
        let _ = call
            .sender
            .finish(Event::Error {
                code: "command_unavailable".into(),
                message: format!("{name}: command is not available to this agent"),
            })
            .await;
        return;
    };

    let stdin = if stdin {
        match read_stdin(&mut call).await {
            Ok(stdin) => Some(stdin),
            Err(message) => {
                let event = Event::Error {
                    code: "invalid_input".into(),
                    message,
                };
                let _ = call.sender.finish(event).await;
                return;
            }
        }
    } else {
        None
    };

    let started = Instant::now();
    let tool_call_id = registration.tool_call_id();
    let snapshot = InvocationSnapshot::load(
        runtime.database().clone(),
        registration.agent_id,
        registration.installed.clone(),
        tool_call_id.clone(),
    )
    .await;
    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let event = Event::Error {
                code: "agent_unavailable".into(),
                message: format!("{name}: could not load the agent: {error}"),
            };
            let _ = call.sender.finish(event).await;
            return;
        }
    };
    let probe = match runtime.probes() {
        Some(probes) => probes.handle(probe_id).await.ok(),
        None => None,
    };
    let bash_call = BashCall {
        bash_session: registration.bash_session.clone(),
        working_directory: cwd,
    };
    let function_call_id = new_function_call_id();
    let mut context = AgentContext::bash_function(snapshot, probe.as_ref(), &runtime, bash_call)
        .with_function_call_id(function_call_id.clone());

    let invocation = BashInvocation {
        args: args.clone(),
        stdin,
    };
    let function = registration
        .functions()
        .iter()
        .find(|function| function.definition().name == name)
        .expect("scope offers the command");
    let output = run(&mut context, function.as_ref(), invocation, &call).await;
    let duration = started.elapsed();

    // State a command staged, such as a read cursor, must be saved before the
    // caller can call again; other calls are recorded without delaying it.
    let private = context.take_staged_private_events();
    let call_event = FunctionCall {
        surface: FunctionSurface::Bash,
        tool_call_id,
        bash_session: Some(registration.bash_session.clone()),
        function_call_id: Some(function_call_id),
        function_id: Some(function.id()),
        name,
        arguments: serde_json::Value::from(args),
        output: recorded_text(&output.stdout),
        error: recorded_text(&output.stderr),
        exit_code: Some(output.exit_code),
        failed: output.exit_code != 0,
        duration,
    };
    let events = build_events(call_event, private);
    let delivered = if events.len() > 1 {
        record(runtime.clone(), registration.agent_id, events).await;
        deliver(&call, &output).await
    } else {
        let delivered = deliver(&call, &output).await;
        tokio::spawn(record(runtime.clone(), registration.agent_id, events));
        delivered
    };
    if let Err(error) = delivered {
        tracing::debug!(%error, "command output was not delivered");
    }
}

fn offers(scope: &ScopeRegistration, name: &str) -> bool {
    scope
        .functions()
        .iter()
        .any(|function| function.definition().name == name)
}

async fn read_stdin(call: &mut Call) -> Result<Vec<u8>, String> {
    let mut input = Vec::new();
    loop {
        match call.next_event().await.map_err(|error| error.to_string())? {
            Event::Data { stream: 0, bytes } => {
                if input.len() + bytes.len() > MAX_STDIN_BYTES {
                    return Err(format!("input exceeds {MAX_STDIN_BYTES} bytes"));
                }
                input.extend(bytes);
            }
            Event::Eof { stream: 0 } => return Ok(input),
            Event::Cancelled => return Err("invocation cancelled".into()),
            _ => {}
        }
    }
}

/// Run the command until it finishes or the caller goes away. A cancelled
/// command gets its cancellation timeout to return.
async fn run(
    context: &mut AgentContext<'_>,
    function: &dyn BashFunction,
    invocation: BashInvocation,
    call: &Call,
) -> BashOutput {
    let (cancel, cancellation) = Cancellation::channel();
    let future = function.execute(invocation, context, cancellation);
    tokio::pin!(future);
    tokio::select! {
        biased;
        output = &mut future => output,
        _ = call.sender.closed() => {
            let _ = cancel.send(());
            let timeout = function.cancellation_timeout();
            tokio::time::timeout(timeout, &mut future)
                .await
                .unwrap_or_else(|_| BashOutput::failure("command cancelled\n", 130))
        }
    }
}

async fn deliver(call: &Call, output: &BashOutput) -> Result<(), ProbeError> {
    if !output.stdout.is_empty() {
        call.sender.write(1, output.stdout.as_bytes()).await?;
    }
    if !output.stderr.is_empty() {
        call.sender.write(2, output.stderr.as_bytes()).await?;
    }
    let status = ExitStatus {
        code: Some(output.exit_code),
        signal: None,
    };
    call.sender
        .finish(Event::Complete {
            status: Some(status),
        })
        .await
}

/// The call's `FunctionCall` event, followed by the private events it staged.
fn build_events(call: FunctionCall, private: Vec<PrivateEvent>) -> Vec<EventBatchItem> {
    std::iter::once(EventBatchItem::Public(NewEvent::new(
        EventType::FunctionCall(call),
    )))
    .chain(private.into_iter().map(EventBatchItem::Private))
    .collect()
}

/// A running agent appends the events at its next save point.
async fn record(runtime: RuntimeHandle, agent: psa::api::AgentId, events: Vec<EventBatchItem>) {
    if let Err(error) = runtime.record_agent_events(agent, events).await {
        tracing::warn!(agent = agent.0, %error, "could not record a bash command call");
    }
}
