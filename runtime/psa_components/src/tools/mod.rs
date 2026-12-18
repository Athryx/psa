//! Concrete native tools. The tool interface is re-exported from `psa_agents`.

mod ask_question;
pub(crate) mod bash;
pub(crate) mod codemode;
mod edit;
mod export_trace;
mod file_ops;
mod find;
pub(crate) mod goal;
mod grep;
mod list_sessions;
mod ls;
pub(crate) mod messaging;
mod read;
mod record_result;
mod reset_codemode;
mod search_ops;
pub(crate) mod subagents;
mod web_extract;
mod web_search;
mod write;

pub use ask_question::AskQuestion;
pub use bash::{Bash, CloseBash, InteractBash};
pub use codemode::CodeMode;
pub use edit::Edit;
pub use export_trace::ExportTrace;
pub use find::Find;
pub use goal::{SetGoal, SetGoalStatus};
pub use grep::Grep;
pub use list_sessions::ListSessions;
pub use ls::Ls;
pub use messaging::{PostMessage, SendMessage};
pub use read::Read;
pub use record_result::RecordResult;
pub use reset_codemode::ResetCodeMode;
pub use subagents::{CreateAgent, ListAgents, WaitMessage};
pub use web_extract::WebExtract;
pub use web_search::WebSearch;
pub use write::Write;

#[cfg(test)]
#[path = "../tests/tools/definition_persistence_tests.rs"]
mod definition_persistence_tests;
#[cfg(test)]
#[path = "../tests/tools/tests.rs"]
mod tests;

pub use psa_agents::tools::*;

use llm_api::api::ToolDefinition;

/// Configuration-independent metadata. Dynamic tools require their installed
/// instance to supply the actual schema; no permissive placeholder is returned.
/// `None` also for functions that are not tools.
pub fn tool_definition(id: ToolId) -> Option<ToolDefinition> {
    Some(match id {
        ToolId::RecordResult
        | ToolId::BoardMessages
        | ToolId::NewBoardMessages
        | ToolId::Decide
        | ToolId::ListDecisionModels
        | ToolId::CodeModeHelp
        | ToolId::PriorResults
        | ToolId::PsaHelp => return None,
        ToolId::AskQuestion => AskQuestion::definition(),
        ToolId::CodeMode => CodeMode::definition(),
        ToolId::ResetCodeMode => ResetCodeMode::definition(),
        ToolId::Read => psa_agents::tools::Tool::definition(&Read),
        ToolId::Edit => psa_agents::tools::Tool::definition(&Edit),
        ToolId::Write => psa_agents::tools::Tool::definition(&Write),
        ToolId::Ls => psa_agents::tools::Tool::definition(&Ls),
        ToolId::Grep => psa_agents::tools::Tool::definition(&Grep),
        ToolId::Find => psa_agents::tools::Tool::definition(&Find),
        ToolId::Bash => Bash::definition(),
        ToolId::InteractBash => InteractBash::definition(),
        ToolId::CloseBash => CloseBash::definition(),
        ToolId::SetGoal => SetGoal::definition(),
        ToolId::SetGoalStatus => SetGoalStatus::definition(),
        ToolId::CreateAgent => CreateAgent::definition(),
        ToolId::SendMessage => SendMessage::definition(),
        ToolId::WaitMessage => WaitMessage::definition(),
        ToolId::ListAgents => ListAgents::definition(),
        ToolId::ExportTrace => ExportTrace::definition(),
        ToolId::ListSessions => ListSessions::definition(),
        ToolId::WebSearch => WebSearch::definition(),
        ToolId::WebExtract => WebExtract::definition(),
        ToolId::PostMessage => PostMessage::definition(),
    })
}
