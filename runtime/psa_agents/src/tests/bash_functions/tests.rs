use super::*;
use crate::{
    AgentError, AgentState,
    agent_context::{AgentContext, InstalledFunctions, InvocationSnapshot},
    agent_manager::testing::Fixture,
    probes::fake_probe::duplex,
    publication::status_event,
    test_support,
};
use psa::api::{
    events::{EventType, FunctionSurface, Log},
    probes::Operation,
};
use psa_shared::probe_transport::{ProbeError, Side, spawn_connection};
use psa_store::{NewEvent, PrivateEvent, PrivateEventKind};
use std::sync::Arc;

#[derive(clap::Args)]
struct RepeatArgs {
    /// Word to repeat.
    word: String,
    /// How many times.
    #[arg(long, default_value_t = 1)]
    times: usize,
}

struct Repeat;

impl Repeat {
    async fn execute_typed(
        &self,
        arguments: RepeatArgs,
        stdin: Option<Vec<u8>>,
        _context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> Result<Json<Vec<String>>, CommandError> {
        if arguments.word == "fail" {
            return Err(CommandError::new("refused").with_exit_code(3));
        }
        let mut words = vec![arguments.word; arguments.times];
        if let Some(stdin) = stdin {
            words.push(String::from_utf8_lossy(&stdin).into_owned());
        }
        Ok(Json(words))
    }
}

impl BashFunction for Repeat {
    fn id(&self) -> ToolId {
        ToolId::PsaHelp
    }

    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: "repeat".into(),
            summary: "Repeat a word".into(),
            description: String::new(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    // Written out rather than as an agent function: it fails with its own
    // exit code and stderr.
    fn execute<'a>(
        &'a self,
        invocation: BashInvocation,
        context: &'a mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> BoxFuture<'a, BashOutput> {
        Box::pin(async move {
            let definition = self.definition();
            let (arguments, format) = match parse_command_line::<RepeatArgs, Json<Vec<String>>>(
                &definition,
                &invocation.args,
            ) {
                Ok(parsed) => parsed,
                Err(output) => return output,
            };
            let result = self
                .execute_typed(arguments, invocation.stdin, context, cancellation)
                .await;
            render_command_result(result, format)
        })
    }
}

fn definition() -> BashFunctionDefinition {
    Repeat.definition()
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn typed_commands_parse_arguments_and_print_help_and_usage_like_clap_programs() {
    let (parsed, format) = parse_command_line::<RepeatArgs, Json<Vec<String>>>(
        &definition(),
        &args(&["hi", "--times", "2"]),
    )
    .unwrap();
    assert_eq!((parsed.word.as_str(), parsed.times), ("hi", 2));
    assert_eq!(format, OutputFormat::Text);

    let (_, format) = parse_command_line::<RepeatArgs, Json<Vec<String>>>(
        &definition(),
        &args(&["hi", "--json"]),
    )
    .unwrap();
    assert_eq!(format, OutputFormat::Json);

    let help =
        parse_command_line::<RepeatArgs, Json<Vec<String>>>(&definition(), &args(&["--help"]))
            .err()
            .unwrap();
    assert_eq!(help.exit_code, 0);
    assert!(help.stdout.contains("Repeat a word"));
    assert!(help.stdout.contains("--json"));
    assert!(help.stdout.contains("--times"));

    let usage = parse_command_line::<RepeatArgs, Json<Vec<String>>>(
        &definition(),
        &args(&["--times", "x"]),
    )
    .err()
    .unwrap();
    assert_eq!(usage.exit_code, 2);
    assert!(usage.stdout.is_empty());
    assert!(
        usage
            .stderr
            .contains("invalid value 'x' for '--times <TIMES>'"),
        "{}",
        usage.stderr
    );
}

#[test]
fn text_only_commands_do_not_accept_json() {
    let error = parse_command_line::<RepeatArgs, String>(&definition(), &args(&["hi", "--json"]))
        .err()
        .unwrap();
    assert_eq!(error.exit_code, 2);
    let help = parse_command_line::<RepeatArgs, String>(&definition(), &args(&["--help"]))
        .err()
        .unwrap();
    assert!(!help.stdout.contains("--json"));
}

#[test]
fn results_render_as_text_or_json_and_errors_go_to_stderr() {
    let value = || Ok(Json(vec!["a".to_owned()]));
    let text = render_command_result(value(), OutputFormat::Text);
    assert_eq!(text, BashOutput::success("[\n  \"a\"\n]\n"));
    let json = render_command_result(value(), OutputFormat::Json);
    assert_eq!(json, BashOutput::success("[\"a\"]\n"));

    let failed = render_command_result::<String>(
        Err(CommandError::new("no").with_exit_code(4)),
        OutputFormat::Text,
    );
    assert_eq!(failed, BashOutput::failure("no\n", 4));
}

fn registration(
    probe_id: psa::api::ProbeId,
    agent_id: psa::api::AgentId,
    session_id: psa::api::SessionId,
) -> ScopeRegistration {
    ScopeRegistration {
        probe_id,
        agent_id,
        session_id,
        bash_session: "bash1".into(),
        tool_call_id: std::sync::Mutex::new(Some("call-1".into())),
        installed: bash_only(vec![Box::new(Repeat)]),
    }
}

fn bash_only(functions: Vec<Box<dyn BashFunction>>) -> InstalledFunctions {
    InstalledFunctions::new(Arc::default(), Arc::default(), Arc::from(functions))
}

#[tokio::test]
async fn scopes_are_found_only_from_their_probe_and_only_while_held() {
    let scopes = BashScopes::default();
    let probe = test_support::probe_metadata().id;
    let other = psa::api::ProbeId(psa::api::probes::Uuid::new_v4());
    let guard = scopes.register(registration(
        probe,
        psa::api::AgentId(1),
        psa::api::SessionId(1),
    ));
    let scope = guard.cli_scope().clone();
    assert!(psa::api::probes::CliScope::is_valid_id(&scope.id));
    assert_eq!(scope.commands, vec!["repeat".to_owned()]);

    assert!(scopes.lookup(probe, &scope.id).is_some());
    assert!(scopes.lookup(other, &scope.id).is_none());
    drop(guard);
    assert!(scopes.lookup(probe, &scope.id).is_none());
}

#[tokio::test]
async fn invocations_run_outside_the_agent_loop_and_are_recorded() {
    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let probe_id = state.session().probe_id;
    let agent_id = state.agent().id;
    let session_id = state.session().id;
    let guard =
        runtime
            .bash_scopes()
            .register(registration(probe_id, agent_id, state.session().id));
    let scope = guard.cli_scope().id.clone();

    let (server_end, probe_end) = duplex();
    let (server, mut requests) = spawn_connection(server_end, Side::Server);
    let (probe, _) = spawn_connection(probe_end, Side::Probe);
    let serving = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            while let Some((operation, call)) = requests.recv().await {
                tokio::spawn(serve_probe_request(
                    runtime.clone(),
                    probe_id,
                    operation,
                    call,
                ));
            }
        })
    };
    let invoke = |name: &str, args: &[&str], stdin: bool| Operation::InvokeCommand {
        scope: scope.clone(),
        name: name.into(),
        args: args.iter().map(|arg| arg.to_string()).collect(),
        cwd: "/work".into(),
        stdin,
    };

    let call = probe
        .start(invoke("repeat", &["hi", "--json"], true))
        .await
        .unwrap();
    call.sender.write(0, b"piped").await.unwrap();
    let output = call.into_output().await.unwrap();
    assert_eq!(output.status.code, Some(0));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "[\"hi\",\"piped\"]\n"
    );

    // A later bash tool call on the session takes over later commands.
    runtime
        .bash_scopes()
        .update_tool_call_id(agent_id, "bash1", Some("call-2".into()));
    let call = probe
        .start(invoke("repeat", &["fail"], false))
        .await
        .unwrap();
    let output = call.into_output().await.unwrap();
    assert_eq!(output.status.code, Some(3));
    assert_eq!(output.stderr, b"refused\n");

    let call = probe.start(invoke("missing", &[], false)).await.unwrap();
    let error = call.into_output().await.unwrap_err();
    assert!(matches!(error, ProbeError::Remote { code, .. } if code == "command_unavailable"));

    // The agent is idle, so the supervisor appends the records directly.
    let calls = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let events = runtime
                .load_all_agent_events(session_id, agent_id)
                .await
                .unwrap();
            let calls: Vec<_> = events
                .into_iter()
                .filter_map(|event| match event.kind {
                    EventType::FunctionCall(call) => Some(call),
                    _ => None,
                })
                .collect();
            if calls.len() == 2 {
                return calls;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let succeeded = calls.iter().find(|call| !call.failed).unwrap();
    assert_eq!(succeeded.surface, FunctionSurface::Bash);
    assert_eq!(succeeded.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(succeeded.bash_session.as_deref(), Some("bash1"));
    assert_eq!(succeeded.arguments, serde_json::json!(["hi", "--json"]));
    assert_eq!(succeeded.exit_code, Some(0));
    assert_eq!(succeeded.function_id, Some(psa::api::ToolId::PsaHelp));
    let failed = calls.iter().find(|call| call.failed).unwrap();
    assert_eq!(failed.error, "refused\n");
    assert_eq!(failed.tool_call_id.as_deref(), Some("call-2"));
    assert!(succeeded.function_call_id.is_some());
    assert_ne!(succeeded.function_call_id, failed.function_call_id);

    // A process that is not in a registered scope sees the same answer.
    drop(guard);
    let call = probe.start(invoke("repeat", &["hi"], false)).await.unwrap();
    let error = call.into_output().await.unwrap_err();
    assert!(matches!(error, ProbeError::Remote { code, .. } if code == "command_unavailable"));

    let unexpected = probe
        .start(Operation::ReadFile {
            path: "/etc/hostname".into(),
        })
        .await
        .unwrap();
    let error = unexpected.into_output().await.unwrap_err();
    assert!(matches!(error, ProbeError::Remote { code, .. } if code == "unsupported_operation"));

    server.close();
    probe.close();
    serving.abort();
}

#[tokio::test]
async fn caller_disconnect_cancels_the_command() {
    struct Hang(tokio::sync::mpsc::UnboundedSender<&'static str>);
    impl BashFunction for Hang {
        fn id(&self) -> ToolId {
            ToolId::PsaHelp
        }
        fn definition(&self) -> BashFunctionDefinition {
            BashFunctionDefinition {
                name: "hang".into(),
                summary: "Wait until cancelled".into(),
                description: String::new(),
            }
        }
        fn cancellation_timeout(&self) -> Duration {
            Duration::from_secs(1)
        }
        fn execute<'a>(
            &'a self,
            _invocation: BashInvocation,
            _context: &'a mut AgentContext<'_>,
            mut cancellation: Cancellation,
        ) -> BoxFuture<'a, BashOutput> {
            Box::pin(async move {
                let _ = self.0.send("started");
                cancellation.cancelled().await;
                let _ = self.0.send("cancelled");
                BashOutput::failure("cancelled\n", 130)
            })
        }
    }

    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let probe_id = state.session().probe_id;
    let (events, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let mut scope = registration(probe_id, state.agent().id, state.session().id);
    scope.installed = bash_only(vec![Box::new(Hang(events))]);
    let guard = runtime.bash_scopes().register(scope);

    let (server_end, probe_end) = duplex();
    let (_server, mut requests) = spawn_connection(server_end, Side::Server);
    let (probe, _) = spawn_connection(probe_end, Side::Probe);
    let call = probe
        .start(Operation::InvokeCommand {
            scope: guard.cli_scope().id.clone(),
            name: "hang".into(),
            args: Vec::new(),
            cwd: "/".into(),
            stdin: false,
        })
        .await
        .unwrap();
    let (operation, served) = requests.recv().await.unwrap();
    let serving = tokio::spawn(serve_probe_request(runtime, probe_id, operation, served));

    assert_eq!(observed.recv().await, Some("started"));
    drop(call);
    assert_eq!(observed.recv().await, Some("cancelled"));
    tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn contexts_see_their_own_saves_and_cannot_change_the_agent_status() {
    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let snapshot = InvocationSnapshot::load(
        runtime.database().clone(),
        state.agent().id,
        bash_only(Vec::new()),
        Some("call-1".into()),
    )
    .await
    .unwrap();
    let call = BashCall {
        bash_session: "bash1".into(),
        working_directory: "/work".into(),
    };
    let mut context = AgentContext::bash_function(snapshot, None, &runtime, call);
    assert_eq!(context.tool_call_id(), Some("call-1"));
    assert_eq!(context.bash_call().unwrap().bash_session, "bash1");
    // Found from the markers without replaying the transcript.
    assert!(context.model_config().is_some());
    assert_eq!(context.model_config(), state.context().model_config());
    let before = context.agent().next_event_id;

    // The agent is idle, so the supervisor appends directly.
    let log = NewEvent::new(EventType::Log(Log {
        error: false,
        message: "from a bash function".into(),
    }));
    context.save_events(&[log]).await.unwrap();
    assert_eq!(context.agent().next_event_id.0, before.0 + 1);

    let error = context
        .save_events(&[status_event(AgentState::Idle)])
        .await
        .unwrap_err();
    assert!(matches!(error, AgentError::InvalidEvents(_)));
    assert_eq!(context.agent().next_event_id.0, before.0 + 1);

    context
        .stage_private_event(PrivateEvent::BoardCursor(7))
        .unwrap();
    let staged = context
        .load_latest_private_event(PrivateEventKind::BoardCursor)
        .await
        .unwrap();
    assert!(matches!(staged, Some(PrivateEvent::BoardCursor(7))));
    drop(context);
    fixture.close().await;
}
