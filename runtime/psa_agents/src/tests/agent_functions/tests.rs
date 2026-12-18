//! One agent function offered on all three surfaces.

use super::*;
use crate::{
    agent_context::{AgentContext, InstalledFunctions, InvocationSnapshot},
    agent_manager::testing::Fixture,
    bash_functions::{BashCall, BashFunction, BashInvocation, BashOutput},
    codemode_functions::{CodeModeError, CodeModeFunction},
    prompts,
    tools::{Tool, ToolOutput},
};
use llm_api::api::ContentBlock;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema, clap::Args)]
#[serde(deny_unknown_fields)]
struct EchoInput {
    /// Text to echo.
    text: String,
    /// What the call does: ok, exit, invalid, fail or cancel.
    #[serde(default = "default_outcome")]
    #[arg(long, default_value = "ok")]
    outcome: String,
}

fn default_outcome() -> String {
    "ok".into()
}

/// The echoed text and the exit code it reports.
#[derive(Serialize, JsonSchema)]
struct Echoed {
    text: String,
    exit_code: i32,
}

impl StructuredOutput for Echoed {
    fn render_text(&self) -> String {
        format!("echo: {}", self.text)
    }

    fn failure(&self) -> Option<Failure> {
        (self.exit_code != 0).then_some(Failure {
            exit_code: self.exit_code,
        })
    }
}

struct Echo;

impl AgentFunction for Echo {
    type Input = EchoInput;
    type Output = ResultClass<Echoed>;

    fn id(&self) -> ToolId {
        ToolId::PsaHelp
    }

    fn name(&self) -> &'static str {
        "echo_text"
    }

    fn description(&self) -> String {
        "Echo text back. Reports what the outcome argument asks for.".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        input: EchoInput,
        _context: &mut AgentContext<'_>,
        _cancellation: Cancellation,
    ) -> Result<ResultClass<Echoed>, FunctionError> {
        let exit_code = match input.outcome.as_str() {
            "ok" => 0,
            "exit" => 3,
            "invalid" => return Err(FunctionError::invalid_value("bad text")),
            "fail" => return Err("could not echo".into()),
            "cancel" => return Err(FunctionError::cancelled()),
            other => return Err(FunctionError::invalid_arguments(format!("{other}?"))),
        };
        Ok(ResultClass(Echoed {
            text: input.text,
            exit_code,
        }))
    }
}

impl ToolSurface for Echo {}
impl CodeModeSurface for Echo {}
impl BashSurface for Echo {}

/// A context like a bash command's; every surface takes the same type.
async fn context(fixture: &Fixture) -> AgentContext<'_> {
    let state = fixture.state(vec![], &[]).await;
    let runtime = &fixture.runtime.handle;
    let installed =
        InstalledFunctions::new(Default::default(), Default::default(), Default::default());
    let snapshot = InvocationSnapshot::load(
        runtime.database().clone(),
        state.agent().id,
        installed,
        None,
    )
    .await
    .unwrap();
    let call = BashCall {
        bash_session: "bash1".into(),
        working_directory: "/work".into(),
    };
    AgentContext::bash_function(snapshot, None, runtime, call)
}

fn interrupted() -> String {
    text(&ToolOutput::error(prompts::tool_interrupted()))
}

fn live() -> (tokio::sync::oneshot::Sender<()>, Cancellation) {
    Cancellation::channel()
}

fn cancelled() -> Cancellation {
    let (sender, cancellation) = Cancellation::channel();
    sender.send(()).unwrap();
    cancellation
}

fn text(output: &ToolOutput) -> String {
    output
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => text.text.clone(),
            _ => panic!("tool output is text"),
        })
        .collect()
}

async fn tool(
    context: &mut AgentContext<'_>,
    arguments: Value,
    cancellation: Cancellation,
) -> ToolOutput {
    Tool::execute(&Echo, arguments, context, cancellation).await
}

async fn codemode(
    context: &mut AgentContext<'_>,
    arguments: Value,
    cancellation: Cancellation,
) -> Result<Value, CodeModeError> {
    CodeModeFunction::execute(&Echo, arguments, context, cancellation).await
}

async fn bash(
    context: &mut AgentContext<'_>,
    args: &[&str],
    cancellation: Cancellation,
) -> BashOutput {
    let invocation = BashInvocation {
        args: args.iter().map(|arg| arg.to_string()).collect(),
        stdin: None,
    };
    BashFunction::execute(&Echo, invocation, context, cancellation).await
}

#[test]
fn each_surface_documents_the_function_from_one_definition() {
    let definition = Tool::definition(&Echo);
    assert_eq!(definition.name, "echo_text");
    assert_eq!(definition.description, Echo.description());
    assert_eq!(definition.strict, Some(false));
    let schema = definition.parameters.as_value();
    assert_eq!(schema["properties"]["text"]["description"], "Text to echo.");

    let function = CodeModeFunction::definition(&Echo);
    assert_eq!(function.parameters, definition.parameters);
    assert!(function.description.ends_with("Not async; do not await."));
    assert_eq!(
        CodeModeFunction::codemode_result_type(&Echo).unwrap().name,
        "Echoed"
    );
    assert!(Echo.python_stub().function.contains("-> Echoed:"));

    let command = BashFunction::definition(&Echo);
    assert_eq!(command.name, "echo-text");
    assert_eq!(command.summary, "Echo text back.");
    assert_eq!(command.description, Echo.description());
}

#[tokio::test]
async fn results_take_each_surfaces_form() {
    let fixture = Fixture::new().await;
    let mut context = context(&fixture).await;

    let (_sender, cancellation) = live();
    let output = tool(&mut context, json!({"text": "hi"}), cancellation).await;
    assert!(!output.error);
    assert_eq!(text(&output), "echo: hi");

    let (_sender, cancellation) = live();
    let value = codemode(&mut context, json!({"text": "hi"}), cancellation).await;
    assert_eq!(
        value.unwrap(),
        json!({"text": "hi", "exit_code": 0, "_text": "echo: hi"})
    );

    let (_sender, cancellation) = live();
    let output = bash(&mut context, &["hi"], cancellation).await;
    assert_eq!(output, BashOutput::success("echo: hi\n"));
    let (_sender, cancellation) = live();
    let output = bash(&mut context, &["hi", "--json"], cancellation).await;
    assert_eq!(output.stdout, "{\"exit_code\":0,\"text\":\"hi\"}\n");

    let (_sender, cancellation) = live();
    let help = bash(&mut context, &["--help"], cancellation).await;
    assert_eq!(help.exit_code, 0);
    assert!(help.stdout.starts_with("Echo text back. Reports what"));
    assert!(help.stdout.contains("Text to echo"));
}

#[tokio::test]
async fn a_result_that_reports_a_failure_is_still_returned() {
    let fixture = Fixture::new().await;
    let mut context = context(&fixture).await;
    let arguments = json!({"text": "hi", "outcome": "exit"});

    let (_sender, cancellation) = live();
    let output = tool(&mut context, arguments.clone(), cancellation).await;
    assert!(output.error);
    assert_eq!(text(&output), "echo: hi");

    let (_sender, cancellation) = live();
    let value = codemode(&mut context, arguments, cancellation)
        .await
        .unwrap();
    assert_eq!(value["exit_code"], 3);

    let (_sender, cancellation) = live();
    let output = bash(&mut context, &["hi", "--outcome", "exit"], cancellation).await;
    assert_eq!(output.exit_code, 3);
    assert_eq!(output.stdout, "echo: hi\n");
}

#[tokio::test]
async fn each_error_kind_takes_each_surfaces_form() {
    let fixture = Fixture::new().await;
    let mut context = context(&fixture).await;
    let cases = [
        ("other", "TypeError", 2, "other?"),
        ("invalid", "ValueError", 2, "bad text"),
        ("fail", "RuntimeError", 1, "could not echo"),
        ("cancel", "RuntimeError", 130, "Execution cancelled"),
    ];
    for (outcome, exception, exit_code, message) in cases {
        let arguments = json!({"text": "hi", "outcome": outcome});
        let (_sender, cancellation) = live();
        let output = tool(&mut context, arguments.clone(), cancellation).await;
        assert!(output.error, "{outcome}");
        if outcome == "cancel" {
            assert_eq!(text(&output), interrupted());
        } else {
            assert_eq!(text(&output), message);
        }

        let (_sender, cancellation) = live();
        let error = codemode(&mut context, arguments, cancellation)
            .await
            .unwrap_err();
        assert_eq!(error.exception_type, exception, "{outcome}");
        assert_eq!(error.message, message);

        let (_sender, cancellation) = live();
        let output = bash(&mut context, &["hi", "--outcome", outcome], cancellation).await;
        assert_eq!(output.exit_code, exit_code, "{outcome}");
        assert_eq!(output.stderr, format!("echo-text: {message}\n"));
    }
}

#[tokio::test]
async fn arguments_that_do_not_parse_never_reach_the_function() {
    let fixture = Fixture::new().await;
    let mut context = context(&fixture).await;

    let (_sender, cancellation) = live();
    let output = tool(&mut context, json!({"text": 1}), cancellation).await;
    assert!(output.error);
    assert!(text(&output).starts_with("Invalid tool arguments"));

    let (_sender, cancellation) = live();
    let error = codemode(&mut context, json!({"words": "hi"}), cancellation)
        .await
        .unwrap_err();
    assert_eq!(error.exception_type, "TypeError");

    let (_sender, cancellation) = live();
    let output = bash(&mut context, &[], cancellation).await;
    assert_eq!(output.exit_code, 2);
    assert!(output.stderr.contains("<TEXT>"));
}

#[tokio::test]
async fn cancellation_is_checked_before_parsing() {
    let fixture = Fixture::new().await;
    let mut context = context(&fixture).await;

    let output = tool(&mut context, json!({"text": 1}), cancelled()).await;
    assert_eq!(text(&output), interrupted());

    let error = codemode(&mut context, json!({"text": 1}), cancelled())
        .await
        .unwrap_err();
    assert_eq!(error, CodeModeError::runtime("Execution cancelled"));

    let output = bash(&mut context, &[], cancelled()).await;
    assert_eq!(output.exit_code, 130);
}

#[test]
fn summaries_default_to_the_first_sentence() {
    assert_eq!(first_sentence("One. Two."), "One.");
    assert_eq!(first_sentence("No full stop"), "No full stop");
    assert_eq!(first_sentence("Line one\nLine two. More"), "Line one");
    assert_eq!(
        first_sentence("Version 1.5 is out. Yes."),
        "Version 1.5 is out."
    );
}
