//! Reads the session message board from CodeMode, leaving filtering to Python.

use super::{
    CodeModeError, CodeModeFunction, CodeModeFunctionDefinition, CodeModeFunctionResult,
    typed_codemode_execute,
};
use crate::bundles::messaging::board::{self, BoardEntry};
use llm_api::api::ToolSchema;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

pub struct BoardMessages;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct BoardMessagesArgs {
    /// Return posts with IDs greater than this; 0 starts at the first post.
    #[serde(default)]
    after: u64,
    /// Maximum posts to return, 1 to 1000.
    #[serde(default = "default_limit")]
    limit: u32,
}

fn default_limit() -> u32 {
    board::DEFAULT_PAGE
}

impl BoardMessages {
    async fn execute_typed(
        &self,
        arguments: BoardMessagesArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> CodeModeFunctionResult {
        board::validate_page_limit(arguments.limit).map_err(value_error)?;
        let read = board::read_posts(
            context.runtime(),
            context.session().id,
            context.agent(),
            arguments.after,
            arguments.limit,
        );
        let entries = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(CodeModeError::runtime("Execution cancelled")),
            entries = read => entries,
        }
        .map_err(CodeModeError::runtime)?;
        Ok(entries_value(&entries))
    }
}

/// The list of dicts posts become in Python.
pub(super) fn entries_value(entries: &[BoardEntry]) -> Value {
    serde_json::to_value(entries).unwrap_or_default()
}

pub(super) fn value_error(message: String) -> CodeModeError {
    CodeModeError {
        exception_type: "ValueError".into(),
        message,
    }
}

impl CodeModeFunction for BoardMessages {
    fn definition(&self) -> CodeModeFunctionDefinition {
        CodeModeFunctionDefinition {
            name: "board_messages".into(),
            description: "Return message board posts with IDs greater than after, oldest first, as dicts with keys id, sender, everyone, mentions (names), mentioned_you, text, and timestamp (RFC 3339). Filter them in Python. Not async; do not await.".into(),
            parameters: ToolSchema::for_type::<BoardMessagesArgs>(),
        }
    }

    fn return_annotation(&self) -> &'static str {
        "list[dict]"
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(1)
    }

    typed_codemode_execute!(BoardMessagesArgs, execute_typed);
}
