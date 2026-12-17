//! `decide`: ask a decision model typed questions about text or JSON.

use super::{
    BashFunction, BashFunctionContext, BashFunctionDefinition, CommandError, CommandOutput,
    board_messages::{failure, usage},
    typed_bash_execute,
};
use crate::bundles::decision_models::{
    DecisionAccess,
    calls::{DecideError, DecisionAnswers},
};
use llm_api::api::decisions::{DecisionAnswer, DecisionQuestion};
use psa::api::events::EventType;
use psa_agents::cancellation::Cancellation;
use psa_store::NewEvent;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

pub const DECIDE: &str = "decide";

#[derive(clap::Args)]
struct DecideArgs {
    /// Decision model from list-decision-models; defaults to the agent's
    /// default decision model.
    #[arg(long)]
    model: Option<String>,
    /// Yes/no question as KEY=INSTRUCTIONS. Repeat for more questions.
    #[arg(long = "question", value_name = "KEY=INSTRUCTIONS")]
    question: Vec<String>,
    /// Questions as a JSON object mapping your key to a question:
    /// {"type":"noul","instructions":...} is yes/no;
    /// {"type":"choice","instructions":...,"criteria":{"option":"description"}}
    /// picks one option; {"type":"score","instructions":...,"criteria":["lowest",...,"highest"]}
    /// rates on a scale.
    #[arg(long, value_name = "JSON")]
    questions: Option<String>,
    /// Text to evaluate; read from stdin when omitted.
    #[arg(long)]
    state: Option<String>,
    /// Parse the state as JSON (an object, or a list of parts evaluated
    /// together) instead of text.
    #[arg(long)]
    state_json: bool,
}

pub struct Decide {
    access: DecisionAccess,
}

impl Decide {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }

    async fn execute_typed(
        &self,
        arguments: DecideArgs,
        stdin: Option<Vec<u8>>,
        context: &BashFunctionContext,
        mut cancellation: Cancellation,
    ) -> Result<DecisionReport, CommandError> {
        let questions = parse_questions(&arguments).map_err(|error| usage(DECIDE, error))?;
        let state = parse_state(&arguments, stdin).map_err(|error| usage(DECIDE, error))?;
        let session = context
            .load_session()
            .await
            .map_err(|error| failure(DECIDE, error))?;

        let decision = self
            .access
            .decide(
                &session,
                arguments.model.as_deref(),
                state,
                questions,
                &mut cancellation,
            )
            .await
            .map_err(|error| match error {
                DecideError::Invalid(message) => usage(DECIDE, message),
                DecideError::Failed(message) => failure(DECIDE, message),
                DecideError::Cancelled(message) => failure(DECIDE, message).with_exit_code(130),
            })?;

        let answers = decision.answers();
        let record = decision.into_record(context.tool_call_id().map(str::to_owned));
        let saved = context
            .record_events(vec![NewEvent::new(EventType::DecisionCall(record))])
            .await;
        // The provider has already answered and charged; losing the record must
        // not lose the result.
        if let Err(error) = saved {
            tracing::warn!(%error, "could not record decision call");
        }
        answers
            .map(DecisionReport)
            .map_err(|error| failure(DECIDE, error))
    }
}

/// `--question` shorthands and `--questions` JSON, merged; at least one.
fn parse_questions(arguments: &DecideArgs) -> Result<BTreeMap<String, DecisionQuestion>, String> {
    let mut questions: BTreeMap<String, DecisionQuestion> = match &arguments.questions {
        Some(json) => {
            serde_json::from_str(json).map_err(|error| format!("invalid --questions: {error}"))?
        }
        None => BTreeMap::new(),
    };
    for question in &arguments.question {
        let Some((key, instructions)) = question.split_once('=') else {
            return Err(format!(
                "--question must be KEY=INSTRUCTIONS, got {question:?}"
            ));
        };
        let question = DecisionQuestion::Noul {
            instructions: instructions.to_owned(),
            criteria: None,
        };
        if questions.insert(key.to_owned(), question).is_some() {
            return Err(format!("question {key:?} is given twice"));
        }
    }
    if questions.is_empty() {
        return Err("give at least one --question or --questions".into());
    }
    Ok(questions)
}

fn parse_state(arguments: &DecideArgs, stdin: Option<Vec<u8>>) -> Result<Value, String> {
    let text = match (&arguments.state, stdin) {
        (Some(state), _) => state.clone(),
        (None, Some(input)) => {
            String::from_utf8(input).map_err(|_| "stdin is not UTF-8 text".to_owned())?
        }
        (None, None) => return Err("give --state or pipe the state on stdin".into()),
    };
    if !arguments.state_json {
        return Ok(Value::String(text));
    }
    serde_json::from_str(&text).map_err(|error| format!("the state is not valid JSON: {error}"))
}

impl BashFunction for Decide {
    fn definition(&self) -> BashFunctionDefinition {
        BashFunctionDefinition {
            name: DECIDE.into(),
            summary: "Ask a decision model yes/no, choice, or score questions about text or JSON; cheap enough to run over many inputs".into(),
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_bash_execute!(DecideArgs, DecisionReport, execute_typed);
}

/// Tab-separated lines: key, answer, confidence. The answer is the probability
/// of yes, the chosen option, or the score; `unanswered` when the model refused
/// or did not answer, which is not a negative verdict. With `--json`:
/// {model, cost, answers}.
struct DecisionReport(DecisionAnswers);

impl CommandOutput for DecisionReport {
    const JSON: bool = true;

    fn render_text(&self) -> String {
        let lines: Vec<_> = self
            .0
            .answers
            .iter()
            .map(|(key, answer)| {
                let Some(answer) = answer else {
                    return format!("{key}\tunanswered\t-");
                };
                let value = match answer {
                    DecisionAnswer::Noul { noul, .. } => format!("{noul:.3}"),
                    DecisionAnswer::Choice { choice, .. } => choice.clone(),
                    DecisionAnswer::Score { score, .. } => format!("{score:.2}"),
                    DecisionAnswer::Refusal | DecisionAnswer::Unsupported => "unanswered".into(),
                };
                let confidence = answer
                    .confidence()
                    .map_or("-".into(), |confidence| format!("{confidence:.2}"));
                format!("{key}\t{value}\t{confidence}")
            })
            .collect();
        lines.join("\n")
    }

    fn render_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}
