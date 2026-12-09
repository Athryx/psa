//! Model-facing messaging tools and helpers shared with the Subagents tools.
mod post_message;
mod send_message;
pub use post_message::PostMessage;
pub use send_message::SendMessage;

use crate::{bundles::messaging::SessionMessaging, prompts, tools::ToolOutput};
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

/// Like [`format_tool_output`], recording the delivered message for clients
/// without showing its IDs to the model.
pub(crate) fn format_delivery_output(
    result: Result<(String, AgentMessageLink), String>,
) -> ToolOutput {
    match result {
        Ok((text, delivery)) => {
            let mut output = format_tool_output(Ok(text));
            output.delivery = Some(delivery);
            output
        }
        Err(error) => format_tool_output(Err(error)),
    }
}

pub(crate) fn format_tool_output(result: Result<String, String>) -> ToolOutput {
    match result {
        Ok(text) => ToolOutput::success(prompts::text(
            prompts::truncate_middle(&text, 50 * 1024).into_owned(),
        )),
        Err(error) => ToolOutput::error(prompts::text(
            prompts::truncate_middle(&error, 50 * 1024).into_owned(),
        )),
    }
}
