//! Model-facing messaging tools and helpers shared with the Subagents tools.
mod post_message;
mod send_message;
pub use post_message::PostMessage;
pub use send_message::SendMessage;

use crate::{agent_functions::FunctionError, bundles::messaging::SessionMessaging, prompts};
use psa::api::{AgentId, events::AgentMessageLink};
use psa_agents::{Agent, agent_context::AgentContext};

/// Optional fields can be absent, but explicitly supplied null is invalid.
pub(crate) fn deserialize_present<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// The one agent in the session named `name`, other than the caller.
pub(crate) fn find_agent_by_name<'a>(
    agents: &'a [Agent],
    caller: AgentId,
    name: &str,
) -> Result<&'a Agent, String> {
    let mut matches = agents.iter().filter(|agent| agent.name == name);
    let target = matches.next().ok_or_else(|| {
        let names: Vec<_> = agents
            .iter()
            .filter(|agent| agent.id != caller)
            .map(|agent| agent.name.as_str())
            .collect();
        match names.as_slice() {
            [] => format!("Unknown agent \"{name}\"; there are no other agents in this session"),
            names => format!(
                "Unknown agent \"{name}\". Agents in this session: {}",
                names.join(", ")
            ),
        }
    })?;
    if matches.next().is_some() {
        return Err(format!("Ambiguous agent name in session: {name}"));
    }
    if target.id == caller {
        return Err("You cannot send a message to yourself".into());
    }
    Ok(target)
}

pub(crate) fn require_messaging(
    handle: &SessionMessaging,
    context: &AgentContext<'_>,
) -> Result<SessionMessaging, String> {
    handle.require_session(context.session().id)?;
    Ok(handle.clone())
}

/// Record the messages a call delivered, for clients to link; the model never
/// sees their IDs. The messages were sent either way, so a failure to record
/// is only logged.
pub(crate) async fn record_deliveries(
    context: &mut AgentContext<'_>,
    links: Vec<AgentMessageLink>,
) {
    for link in links {
        if let Err(error) = context.record_delivery(link).await {
            tracing::warn!(%error, "could not record a delivered message");
        }
    }
}

/// A messaging result as an agent function returns it, middle-truncated to
/// 50 KiB.
pub(crate) fn bound_result(result: Result<String, String>) -> Result<String, FunctionError> {
    let bound = |text: String| prompts::truncate_middle(&text, 50 * 1024).into_owned();
    result
        .map(bound)
        .map_err(|error| FunctionError::failed(bound(error)))
}
