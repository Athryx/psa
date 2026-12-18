use super::ToolSystemPrompt;
use crate::{
    agent_functions::{AgentFunction, CodeModeSurface, FunctionError, ToolSurface},
    prompts,
};
use llm_api::api::ToolDefinition;
use psa::api::{AskQuestionRequest, ClientQuery, ClientQueryResponse, ToolId};
use psa_agents::{
    agent_context::AgentContext, cancellation::Cancellation, client_queries::ClientQueryError,
};
use std::time::Duration;

const MAX_OUTPUT_BYTES: usize = 50 * 1024;

const DESCRIPTION: &str = "Ask the user one or more related questions together. Each question may include suggested choices; free-form answers are always accepted. Waits for client answers or cancellation. Returns the ordered answers as JSON, middle-truncated to 50 KiB when necessary.";

pub struct AskQuestion;

impl AskQuestion {
    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<AskQuestionRequest>("ask_question", DESCRIPTION, Some(false))
    }
}

impl AgentFunction for AskQuestion {
    type Input = AskQuestionRequest;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::AskQuestion
    }

    fn name(&self) -> &'static str {
        "ask_question"
    }

    fn description(&self) -> String {
        DESCRIPTION.into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(3)
    }

    async fn execute(
        &self,
        arguments: AskQuestionRequest,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let result = context
            .query_client(ClientQuery::AskQuestion(arguments), &mut cancellation)
            .await;
        format_query_result(result)
    }
}

impl ToolSurface for AskQuestion {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Group related questions in one request. Supply choices when useful, but allow the user to answer freely. Answers correspond to questions in order; long answer output is middle-truncated to 50 KiB.".into()),
            rules: Vec::new(),
        }
    }
}

impl CodeModeSurface for AskQuestion {
    fn is_async(&self) -> bool {
        true
    }
}

fn format_query_result(
    result: Result<ClientQueryResponse, ClientQueryError>,
) -> Result<String, FunctionError> {
    let message = match result {
        Ok(ClientQueryResponse::AskQuestion(response)) => match serde_json::to_string(&response) {
            Ok(json) => return Ok(prompts::truncate_middle(&json, MAX_OUTPUT_BYTES).into_owned()),
            Err(error) => format!("Could not encode client answers: {error}"),
        },
        Err(ClientQueryError::Cancelled) => return Err(FunctionError::cancelled()),
        Err(ClientQueryError::InvalidRequest(reason)) => {
            format!("Invalid question request: {reason}")
        }
        Err(ClientQueryError::InvalidResponse(reason)) => {
            format!("Invalid client answer: {reason}")
        }
        Err(error) => format!("Could not ask the client: {error}"),
    };
    Err(FunctionError::failed(prompts::truncate_middle(
        &message,
        MAX_OUTPUT_BYTES,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_functions::FunctionErrorKind;
    use llm_api::api::parse_tool_arguments;
    use psa::api::{AskQuestionResponse, ClientAnswer};
    use serde_json::json;

    #[test]
    fn schema_uses_the_shared_question_request() {
        let definition = AskQuestion::definition();
        let schema = definition.parameters.as_value();
        assert_eq!(definition.name, "ask_question");
        assert_eq!(definition.strict, Some(false));
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["questions"]));
        assert_eq!(schema["properties"]["questions"]["type"], "array");
        let question = &schema["$defs"]["ClientQuestion"];
        assert_eq!(question["additionalProperties"], false);
        assert_eq!(question["required"], json!(["question"]));
        assert_eq!(question["properties"]["choices"]["type"], "array");
        assert!(
            definition
                .parameters
                .validate_openai_parameters(Some(false))
                .is_ok()
        );
    }

    #[test]
    fn typed_arguments_accept_grouped_questions_and_optional_choices() {
        let request = parse_tool_arguments::<AskQuestionRequest>(json!({
            "questions": [
                {"question": "Which direction?", "choices": ["Left", "Right"]},
                {"question": "Any constraints?"}
            ]
        }))
        .unwrap();
        assert_eq!(request.questions.len(), 2);
        assert_eq!(request.questions[0].choices, ["Left", "Right"]);
        assert!(request.questions[1].choices.is_empty());
        assert!(ClientQuery::AskQuestion(request).validate().is_ok());
    }

    #[test]
    fn typed_arguments_reject_missing_extra_wrong_type_and_nested_fields() {
        for arguments in [
            json!({}),
            json!(null),
            json!({"questions": "not an array"}),
            json!({"questions": [], "extra": true}),
            json!({"questions": [{}]}),
            json!({"questions": [{"question": 1}]}),
            json!({"questions": [{"question": "Q", "extra": true}]}),
            json!({"questions": [{"question": "Q", "choices": null}]}),
            json!({"questions": [{"question": "Q", "choices": [1]}]}),
        ] {
            assert!(parse_tool_arguments::<AskQuestionRequest>(arguments).is_err());
        }
        let error = parse_tool_arguments::<AskQuestionRequest>(json!({
            "questions": [{"question": "Q", "choices": ["yes", 1]}]
        }))
        .unwrap_err()
        .to_string();
        assert!(error.contains("questions[0].choices[1]"), "{error}");
    }

    #[test]
    fn query_validation_rejects_empty_or_blank_questions_and_choices() {
        for arguments in [
            json!({"questions": []}),
            json!({"questions": [{"question": "  "}]}),
            json!({"questions": [{"question": "Q", "choices": [" "]}]}),
        ] {
            let request = parse_tool_arguments::<AskQuestionRequest>(arguments).unwrap();
            assert!(ClientQuery::AskQuestion(request).validate().is_err());
        }
    }

    #[test]
    fn output_is_the_answer_payload_including_freeform_text_and_notes() {
        let response = AskQuestionResponse {
            answers: vec![ClientAnswer {
                answer: "A different option".into(),
                notes: Some("Why this works".into()),
            }],
        };
        let expected = serde_json::to_value(&response).unwrap();
        let output = format_query_result(Ok(ClientQueryResponse::AskQuestion(response))).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&output).unwrap(),
            expected
        );
    }

    #[test]
    fn answer_and_error_output_are_middle_bounded_on_unicode_boundaries() {
        let answer = format!("begin{}end", "界".repeat(MAX_OUTPUT_BYTES));
        let output =
            format_query_result(Ok(ClientQueryResponse::AskQuestion(AskQuestionResponse {
                answers: vec![ClientAnswer {
                    answer: answer.clone(),
                    notes: None,
                }],
            })))
            .unwrap();
        assert!(output.len() <= MAX_OUTPUT_BYTES);
        assert!(output.contains("begin"));
        assert!(output.contains("end"));

        let error = format_query_result(Err(ClientQueryError::InvalidRequest(answer))).unwrap_err();
        assert!(error.message.len() <= MAX_OUTPUT_BYTES);
        assert!(error.message.contains("begin"));
        assert!(error.message.ends_with("end"));
    }

    #[test]
    fn cancellation_and_service_errors_are_model_facing() {
        let cancelled = format_query_result(Err(ClientQueryError::Cancelled)).unwrap_err();
        assert_eq!(cancelled, FunctionError::cancelled());
        for error in [ClientQueryError::Unavailable, ClientQueryError::Overloaded] {
            let error = format_query_result(Err(error)).unwrap_err();
            assert_eq!(error.kind, FunctionErrorKind::Failed);
            assert!(error.message.contains("Could not ask the client"));
        }
    }
}
