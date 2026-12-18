//! `decide`: ask a decision model typed questions about text or JSON state.
//!
//! Decision models return probabilities in one request instead of generating
//! text, which makes them cheap enough to run over large amounts of data. Every
//! call is recorded as a public `DecisionCall` event.

use super::{
    AgentFunction, BashSurface, CodeModeSurface, CommandInput, CommandOutput, FunctionError,
    IntoPython, PythonType,
};
use crate::bundles::decision_models::{
    DecisionAccess,
    calls::{DecideError, DecisionAnswers},
};
use llm_api::api::decisions::{DecisionAnswer, DecisionQuestion};
use psa::api::{ToolId, events::EventType};
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_store::NewEvent;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

pub struct Decide {
    access: DecisionAccess,
}

impl Decide {
    pub(crate) fn new(access: DecisionAccess) -> Self {
        Self { access }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecideInput {
    /// Decision model from list_decision_models(). May be omitted when the
    /// agent has a default decision model.
    #[serde(default)]
    pub(crate) model: Option<String>,
    /// What to evaluate: a string, a JSON object, or a list of parts
    /// evaluated together.
    pub(crate) state: Value,
    /// Your own key for each question, mapped to the question.
    pub(crate) questions: BTreeMap<String, DecisionQuestion>,
}

/// The command's arguments: yes/no shorthands, and the state from stdin.
#[derive(clap::Args)]
pub struct DecideArgs {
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

impl CommandInput for DecideInput {
    type Args = DecideArgs;

    fn from_command(args: DecideArgs, stdin: Option<Vec<u8>>) -> Result<Self, FunctionError> {
        let questions = parse_questions(&args).map_err(FunctionError::invalid_value)?;
        let state = parse_state(&args, stdin).map_err(FunctionError::invalid_value)?;
        Ok(Self {
            model: args.model,
            state,
            questions,
        })
    }
}

impl AgentFunction for Decide {
    type Input = DecideInput;
    type Output = DecisionReport;

    fn id(&self) -> ToolId {
        ToolId::Decide
    }

    fn name(&self) -> &'static str {
        "decide"
    }

    fn description(&self) -> String {
        "Ask a decision model typed questions about state (a string, a JSON object, or a list of parts) and get probabilities back in one cheap request; it generates no text. Use it to classify, filter or score large amounts of data, and run many calls concurrently with asyncio.gather. questions maps your own key to a question: {type: \"noul\", instructions} is yes/no; {type: \"choice\", instructions, criteria: {option: description}} picks one option; {type: \"score\", instructions, criteria: [lowest, ..., highest]} rates on a scale. Returns {model, cost, answers} where answers maps each key to {type, noul | choice | score, confidence, probabilities}, or None when the model refused or did not answer; None is not a negative verdict. See list_decision_models() for models.".into()
    }

    fn summary(&self) -> String {
        "Ask a decision model yes/no, choice, or score questions about text or JSON; cheap enough to run over many inputs".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn execute(
        &self,
        input: DecideInput,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<DecisionReport, FunctionError> {
        let decision = self
            .access
            .decide(
                context.session(),
                input.model.as_deref(),
                input.state,
                input.questions,
                &mut cancellation,
            )
            .await
            .map_err(|error| match error {
                DecideError::Invalid(message) => FunctionError::invalid_value(message),
                DecideError::Failed(message) => FunctionError::failed(message),
                DecideError::Cancelled(message) => {
                    FunctionError::new(super::FunctionErrorKind::Cancelled, message)
                }
            })?;

        let answers = decision.answers();
        let record = decision.into_record(context.tool_call_id().map(str::to_owned));
        let saved = context
            .save_events(&[NewEvent::new(EventType::DecisionCall(record))])
            .await;
        // The provider has already answered and charged; losing the record must
        // not lose the result.
        if let Err(error) = saved {
            tracing::warn!(%error, "could not record decision call");
        }
        Ok(DecisionReport(answers?))
    }
}

impl CodeModeSurface for Decide {
    fn is_async(&self) -> bool {
        true
    }
}

impl BashSurface for Decide {}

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

/// {model, cost, answers}, or as text tab-separated lines: key, answer,
/// confidence. The answer is the probability of yes, the chosen option, or the
/// score; `unanswered` when the model refused or did not answer, which is not
/// a negative verdict.
pub struct DecisionReport(DecisionAnswers);

impl IntoPython for DecisionReport {
    fn python_type() -> PythonType {
        PythonType::Annotation("dict")
    }

    fn into_python(self) -> Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}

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

    fn render_json(&self) -> Value {
        serde_json::to_value(&self.0).unwrap_or_default()
    }
}
