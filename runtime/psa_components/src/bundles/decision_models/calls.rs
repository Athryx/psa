//! Decision operations shared by the CodeMode and bash functions: listing the
//! allowed models and making one decision call. Each surface parses its own
//! arguments, records the call with its own tool call ID, and formats results.

use super::DecisionAccess;
use llm_api::{
    api::decisions::{DecisionAnswer, DecisionQuestion, DecisionRequest, DecisionResponse},
    providers::Model,
};
use psa::api::DecisionCall;
use psa_agents::cancellation::Cancellation;
use psa_store::Session;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

/// A model the agent may pass to a decision call.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub(crate) struct DecisionModelEntry {
    /// The slug to pass as the model.
    pub(crate) model: String,
    /// Catalog details, when the catalog knows the model.
    #[serde(flatten)]
    pub(crate) details: Option<DecisionModelDetails>,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub(crate) struct DecisionModelDetails {
    pub(crate) name: String,
    pub(crate) context_window: Option<u64>,
    pub(crate) input_modalities: Vec<String>,
    pub(crate) input_cost_per_million_tokens: Option<f64>,
}

/// Why a decision call was not made, or did not finish.
pub(crate) enum DecideError {
    /// The arguments were wrong: an unknown model or invalid questions.
    Invalid(String),
    /// The allowed models could not be resolved.
    Failed(String),
    /// Cancelled while the provider was answering; nothing is recorded.
    Cancelled(String),
}

/// A decision call the provider answered or failed. Either way it is recorded.
pub(crate) struct Decision {
    pub(crate) request: DecisionRequest,
    pub(crate) response: Result<DecisionResponse, String>,
    pub(crate) duration: Duration,
}

/// What a caller gets back: unanswered questions are `None`, since a refusal
/// or a missing answer is not a negative verdict.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DecisionAnswers {
    pub(crate) model: String,
    pub(crate) cost: Option<f64>,
    pub(crate) answers: BTreeMap<String, Option<DecisionAnswer>>,
}

impl DecisionAccess {
    /// The allowed models that can be called now, in policy order. Models
    /// without credentials or outside the catalog's decision models are left
    /// out.
    pub(crate) async fn list_models(
        &self,
        session: &Session,
    ) -> Result<Vec<DecisionModelEntry>, String> {
        let mut entries = Vec::new();
        for model in self.legal_models(session).await? {
            if !self.handle.is_available(&model) {
                continue;
            }
            let Ok(info) = self.handle.describe(&model).await else {
                continue;
            };
            entries.push(DecisionModelEntry {
                model: model.slug(),
                details: info.map(|info| DecisionModelDetails {
                    name: info.name,
                    context_window: info.context_window,
                    input_modalities: info.input_modalities,
                    input_cost_per_million_tokens: info.cost.rates.input,
                }),
            });
        }
        Ok(entries)
    }

    /// Ask `model`, or the default model when `None`, the questions about `state`.
    pub(crate) async fn decide(
        &self,
        session: &Session,
        model: Option<&str>,
        state: Value,
        questions: BTreeMap<String, DecisionQuestion>,
        cancellation: &mut Cancellation,
    ) -> Result<Decision, DecideError> {
        let model = self.select_model(model, session).await?;
        self.handle
            .describe(&model)
            .await
            .map_err(DecideError::Invalid)?;
        let request = DecisionRequest {
            model,
            state,
            questions,
        };
        request
            .validate()
            .map_err(|error| DecideError::Invalid(error.to_string()))?;

        let started = Instant::now();
        let result = self.handle.call(request.clone(), cancellation).await;
        let duration = started.elapsed();
        let response = match result {
            Ok(response) => Ok(response),
            Err(failure) if failure.cancelled => {
                return Err(DecideError::Cancelled(failure.message));
            }
            Err(failure) => Err(failure.message),
        };
        Ok(Decision {
            request,
            response,
            duration,
        })
    }

    /// An explicit name must be legal; otherwise the policy's default is used.
    async fn select_model(
        &self,
        requested: Option<&str>,
        session: &Session,
    ) -> Result<Model, DecideError> {
        let legal = self
            .legal_models(session)
            .await
            .map_err(DecideError::Failed)?;
        let listing = || legal.iter().map(Model::slug).collect::<Vec<_>>().join(", ");

        let Some(requested) = requested else {
            if let Some(model) = self.policy.default_model(&legal) {
                return Ok(model);
            }
            if legal.is_empty() {
                return Err(DecideError::Invalid(
                    "No decision models are available to this agent".into(),
                ));
            }
            return Err(DecideError::Invalid(format!(
                "model is required; choose one of: {}",
                listing()
            )));
        };
        let model = Model::parse_slug(requested)
            .map_err(|error| DecideError::Invalid(error.to_string()))?;
        if legal.contains(&model) {
            return Ok(model);
        }
        Err(DecideError::Invalid(format!(
            "{requested} is not an allowed decision model; choose one of: {}",
            listing()
        )))
    }
}

impl Decision {
    /// The answers, or the provider's failure message.
    pub(crate) fn answers(&self) -> Result<DecisionAnswers, String> {
        let response = self.response.as_ref().map_err(Clone::clone)?;
        let answers = self
            .request
            .questions
            .keys()
            .map(|key| {
                let answer = response
                    .answers
                    .get(key)
                    .filter(|answer| answer.is_answered())
                    .cloned();
                (key.clone(), answer)
            })
            .collect();
        Ok(DecisionAnswers {
            model: self.request.model.slug(),
            cost: response.usage.cost,
            answers,
        })
    }

    /// The public record of this call, linked to the tool call that made it.
    pub(crate) fn into_record(self, tool_call_id: Option<String>) -> DecisionCall {
        DecisionCall {
            tool_call_id,
            request: self.request,
            response: self.response,
            duration: self.duration,
        }
    }
}
