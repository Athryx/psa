//! Board and decision commands, invoked the way a probe forwards them.

use super::*;
use crate::{
    agent_functions::{BoardMessages, Decide, ListDecisionModels, NewBoardMessages},
    tools::PostMessage,
};
use crate::{
    bundles::session::SessionBundleResources,
    codemode_functions::decision_tests::{access, fake_endpoint, fixed, response_body},
};
use psa::api::{AgentId, SessionId, events::EventType, probes::Operation};
use psa_agents::{
    NewAgent,
    agent_context::InstalledFunctions,
    agent_manager::testing::Fixture,
    bash_functions::{ScopeGuard, ScopeRegistration, serve_probe_request},
    probes::fake_probe::duplex,
    runtime_handle::RuntimeHandle,
};
use psa_shared::probe_transport::{Connection, Side, spawn_connection};
use psa_store::{NewBoardPost, PrivateEvent, PrivateEventKind};
use std::{sync::Arc, time::Duration};

const BOARD_MESSAGES: &str = "board-messages";
const NEW_BOARD_MESSAGES: &str = "new-board-messages";
const POST_MESSAGE: &str = "post-message";
const LIST_DECISION_MODELS: &str = "list-decision-models";
const DECIDE: &str = "decide";

/// A registered bash scope and a probe-side connection to call into it.
struct Shell {
    scope: String,
    probe: Connection,
    _guard: ScopeGuard,
    serving: tokio::task::JoinHandle<()>,
}

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Shell {
    fn start(
        runtime: &RuntimeHandle,
        probe_id: psa::api::ProbeId,
        agent_id: AgentId,
        session_id: SessionId,
        functions: Vec<Box<dyn BashFunction>>,
    ) -> Self {
        let guard = runtime.bash_scopes().register(ScopeRegistration {
            probe_id,
            agent_id,
            session_id,
            bash_session: "bash1".into(),
            tool_call_id: std::sync::Mutex::new(Some("call-1".into())),
            installed: InstalledFunctions::new(
                Arc::default(),
                Arc::default(),
                Arc::from(functions),
            ),
        });
        let (server_end, probe_end) = duplex();
        let (_server, mut requests) = spawn_connection(server_end, Side::Server);
        let (probe, _) = spawn_connection(probe_end, Side::Probe);
        let runtime = runtime.clone();
        let serving = tokio::spawn(async move {
            let _server = _server;
            while let Some((operation, call)) = requests.recv().await {
                tokio::spawn(serve_probe_request(
                    runtime.clone(),
                    probe_id,
                    operation,
                    call,
                ));
            }
        });
        Self {
            scope: guard.cli_scope().id.clone(),
            probe,
            _guard: guard,
            serving,
        }
    }

    async fn run(&self, name: &str, args: &[&str], stdin: Option<&[u8]>) -> Output {
        let operation = Operation::InvokeCommand {
            scope: self.scope.clone(),
            name: name.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            cwd: "/work".into(),
            stdin: stdin.is_some(),
        };
        let call = self.probe.start(operation).await.unwrap();
        if let Some(input) = stdin {
            call.sender.write(0, input).await.unwrap();
        }
        let output = call.into_output().await.unwrap();
        Output {
            code: output.status.code.unwrap(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn close(self) {
        self.probe.close();
        self.serving.abort();
    }
}

fn entry(function: impl BashFunction) -> Box<dyn BashFunction> {
    Box::new(function)
}

async fn create_agent(fixture: &Fixture, session: SessionId, name: &str) -> AgentId {
    let mut cursor = fixture.database.write().await.unwrap();
    let agent = cursor
        .create_agent(
            session,
            NewAgent {
                subagent_parent_id: None,
                interactive: false,
                hidden: false,
                definition_id: psa::api::AgentDefinitionId(1),
                name: name.into(),
            },
        )
        .await
        .unwrap();
    cursor.commit().await.unwrap();
    agent.id
}

async fn post_as(fixture: &Fixture, session: SessionId, sender: AgentId, content: &str) {
    let mut cursor = fixture.database.write().await.unwrap();
    cursor
        .add_board_post(NewBoardPost {
            session_id: session,
            sender,
            everyone: false,
            mentions: vec![],
            content: content.into(),
        })
        .await
        .unwrap();
    cursor.commit().await.unwrap();
}

#[tokio::test]
async fn board_commands_post_read_and_move_the_shared_read_cursor() {
    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let (session, reader, probe_id) = (
        state.session().id,
        state.agent().id,
        state.session().probe_id,
    );
    let other = create_agent(&fixture, session, "other").await;
    let mut resources = SessionBundleResources::start(session, runtime.clone(), None);
    let shell = Shell::start(
        &runtime,
        probe_id,
        reader,
        session,
        vec![
            entry(BoardMessages),
            entry(NewBoardMessages),
            entry(PostMessage::with_handle(resources.handle().messaging())),
        ],
    );

    let posted = shell
        .run(POST_MESSAGE, &[], Some(b"hello from bash\n"))
        .await;
    assert_eq!(posted.code, 0, "{}", posted.stderr);
    assert_eq!(posted.stdout, "Posted #1 to the board.\n");
    post_as(&fixture, session, other, "first reply").await;
    post_as(&fixture, session, other, "second reply").await;

    let listed = shell.run(BOARD_MESSAGES, &["--json"], None).await;
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    let posts: serde_json::Value = serde_json::from_str(&listed.stdout).unwrap();
    let ids: Vec<_> = posts
        .as_array()
        .unwrap()
        .iter()
        .map(|post| post["id"].clone())
        .collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(posts[0]["text"], "hello from bash");
    assert_eq!(posts[1]["sender"], "other");

    let text = shell.run(BOARD_MESSAGES, &["--after", "2"], None).await;
    assert!(text.stdout.starts_with("#3 other "), "{}", text.stdout);
    assert!(text.stdout.ends_with("\nsecond reply\n"), "{}", text.stdout);

    // The reader's own post is skipped but marked read; the cursor is saved
    // before the output returns, so an immediate second call sees it.
    let new = shell.run(NEW_BOARD_MESSAGES, &["--json"], None).await;
    assert_eq!(new.code, 0, "{}", new.stderr);
    let posts: serde_json::Value = serde_json::from_str(&new.stdout).unwrap();
    let ids: Vec<_> = posts
        .as_array()
        .unwrap()
        .iter()
        .map(|post| post["id"].clone())
        .collect();
    assert_eq!(ids, [2, 3]);
    let again = shell.run(NEW_BOARD_MESSAGES, &[], None).await;
    assert_eq!(again.stdout, "No posts.\n");
    let saved = runtime
        .load_latest_private_event(reader, PrivateEventKind::BoardCursor)
        .await
        .unwrap();
    assert!(
        matches!(saved, Some(PrivateEvent::BoardCursor(3))),
        "{saved:?}"
    );

    let bad_limit = shell.run(BOARD_MESSAGES, &["--limit", "0"], None).await;
    assert_eq!(bad_limit.code, 2);
    assert!(
        bad_limit
            .stderr
            .starts_with("board-messages: limit must be"),
        "{}",
        bad_limit.stderr
    );
    let no_message = shell.run(POST_MESSAGE, &[], None).await;
    assert_eq!(no_message.code, 2);
    let unknown = shell
        .run(POST_MESSAGE, &["hi", "--mention", "nobody"], None)
        .await;
    assert_eq!(unknown.code, 1);
    assert!(
        unknown.stderr.contains("Unknown agent \"nobody\""),
        "{}",
        unknown.stderr
    );

    shell.close();
    resources.cleanup().await.unwrap();
    fixture.close().await;
}

#[tokio::test]
async fn decide_reads_state_from_stdin_and_records_the_decision() {
    let endpoint = fake_endpoint("200 OK", response_body(0.25)).await;
    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let (session, agent, probe_id) = (
        state.session().id,
        state.agent().id,
        state.session().probe_id,
    );
    let access = access(Some(&endpoint), &[fixed("openrouter/vendor/decider")], true);
    let shell = Shell::start(
        &runtime,
        probe_id,
        agent,
        session,
        vec![
            entry(Decide::new(access.clone())),
            entry(ListDecisionModels::new(access)),
        ],
    );

    let questions = r#"{"action":{"type":"choice","instructions":"What should we do?","criteria":{"refund":"Refund","resend":"Resend"}},"tone":{"type":"noul","instructions":"Polite?"}}"#;
    let decided = shell
        .run(
            DECIDE,
            &[
                "--question",
                "angry=Is the customer angry?",
                "--questions",
                questions,
            ],
            Some(b"The package never arrived."),
        )
        .await;
    assert_eq!(decided.code, 0, "{}", decided.stderr);
    assert_eq!(
        decided.stdout,
        "action\trefund\t-\nangry\t0.250\t0.90\ntone\tunanswered\t-\n"
    );
    let request = endpoint.requests.lock().unwrap()[0].clone();
    assert_eq!(request["state"], "The package never arrived.");
    assert_eq!(request["questions"]["angry"]["type"], "noul");

    let json = shell
        .run(
            DECIDE,
            &[
                "--question",
                "angry=Angry?",
                "--state",
                "{\"a\":1}",
                "--state-json",
                "--json",
            ],
            None,
        )
        .await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    let value: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(value["model"], "openrouter/vendor/decider");
    assert_eq!(value["cost"], 0.25);
    let request = endpoint.requests.lock().unwrap()[1].clone();
    assert_eq!(request["state"], serde_json::json!({"a": 1}));

    for (args, expected) in [
        (vec!["--state", "x"], "give at least one --question"),
        (
            vec!["--question", "angry"],
            "--question must be KEY=INSTRUCTIONS",
        ),
        (vec!["--question", "a=b"], "give --state or pipe"),
        (
            vec![
                "--question",
                "a=b",
                "--state",
                "x",
                "--model",
                "openrouter/vendor/other",
            ],
            "is not an allowed decision model",
        ),
    ] {
        let output = shell.run(DECIDE, &args, None).await;
        assert_eq!(output.code, 2, "{args:?}");
        assert!(
            output.stderr.contains(expected),
            "{args:?}: {}",
            output.stderr
        );
    }

    let models = shell.run(LIST_DECISION_MODELS, &[], None).await;
    assert_eq!(models.code, 0, "{}", models.stderr);
    assert_eq!(models.stdout, "openrouter/vendor/decider\t-\t-\t-\n");

    // Each decision is a public DecisionCall linked to the bash session's tool call.
    let events = runtime.load_all_agent_events(session, agent).await.unwrap();
    let decisions: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventType::DecisionCall(call) => Some(call),
            _ => None,
        })
        .collect();
    assert_eq!(decisions.len(), 2);
    assert!(
        decisions
            .iter()
            .all(|call| call.tool_call_id.as_deref() == Some("call-1"))
    );

    shell.close();
    tokio::time::sleep(Duration::from_millis(10)).await;
    fixture.close().await;
}

#[tokio::test]
async fn trace_commands_list_sessions_and_explain_themselves() {
    let fixture = Fixture::new().await;
    let state = fixture.state(vec![], &[]).await;
    let runtime = fixture.runtime.handle.clone();
    let session = state.session().id;
    let shell = Shell::start(
        &runtime,
        state.session().probe_id,
        state.agent().id,
        session,
        vec![
            entry(crate::tools::ListSessions),
            entry(crate::tools::ExportTrace),
        ],
    );

    let listed = shell.run("list-sessions", &[], None).await;
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert!(
        listed.stdout.contains(&format!("{} (current)", session.0)),
        "{}",
        listed.stdout
    );

    let help = shell.run("export-trace", &["--help"], None).await;
    assert_eq!(help.code, 0, "{}", help.stderr);
    for expected in [
        "Export a psa session",
        "<PATH>",
        "--session-id",
        "--overwrite",
    ] {
        assert!(
            help.stdout.contains(expected),
            "{expected}: {}",
            help.stdout
        );
    }
    let missing = shell.run("export-trace", &[], None).await;
    assert_eq!(missing.code, 2);

    shell.close();
    fixture.close().await;
}

#[tokio::test]
async fn bash_exposes_other_bundles_commands_only_with_its_functions_flag() {
    use crate::{bundles::BundleConfig, codemode_functions::registration_tests};
    use psa_agents::{probes::ProbeRegistry, publication::Publication, supervisor::Runtime};

    let directory = tempfile::tempdir().unwrap();
    let database = psa_store::Database::open(directory.path().join("bundle.sqlite3"))
        .await
        .unwrap();
    let runtime = Runtime::start(
        database.clone(),
        Publication::default(),
        psa_models::ProviderRegistry::default(),
        ProbeRegistry::start("test-probe-key".into()),
        Arc::new(crate::bundles::BuiltinComponents::default()),
    )
    .await
    .unwrap();
    let (mut definition, agent, session) = registration_tests::snapshots();
    let mut resources = SessionBundleResources::start(session.id, runtime.handle.clone(), None);

    for functions in [false, true] {
        definition.bundles = vec![
            BundleConfig::MessageBoard,
            BundleConfig::DecisionModels {
                models: Vec::new(),
                first_model_default: true,
            },
            BundleConfig::Traces,
            BundleConfig::Bash { functions },
        ];
        let mut components = crate::bundles::BuiltinComponents::default()
            .install_bundles(&definition, &agent, &session, Some(&resources.handle()))
            .await
            .unwrap();
        let names: Vec<_> = components
            .bash_functions
            .iter()
            .map(|function| function.definition().name)
            .collect();
        let described: Vec<_> = components
            .describe()
            .bundles
            .into_iter()
            .flat_map(|bundle| bundle.bash_functions)
            .map(|function| function.name)
            .collect();
        let hooked = components
            .hooks
            .agent_create
            .iter()
            .any(|hook| hook.name() == "BashFunctions");
        if functions {
            let expected = [
                BOARD_MESSAGES,
                NEW_BOARD_MESSAGES,
                POST_MESSAGE,
                LIST_DECISION_MODELS,
                DECIDE,
                "list-sessions",
                "export-trace",
                PSA_HELP,
            ];
            assert_eq!(names, expected);
            assert_eq!(described, expected);
            assert!(hooked);
        } else {
            assert!(names.is_empty(), "{names:?}");
            assert!(described.is_empty(), "{described:?}");
            assert!(!hooked);
        }
        components.cleanup().await.unwrap();
    }

    resources.cleanup().await.unwrap();
    runtime.shutdown().await.unwrap();
    database.close().await;
}
