use super::{find_agent_by_name, format_tool_output, require_messaging};
use crate::{
    bundles::messaging::SessionMessaging,
    prompts,
    tools::{Tool, ToolOutput, typed_tool_execute},
};
use llm_api::api::ToolDefinition;
use psa::api::{AgentDefinitionId, BundleId};
use psa_agents::{Agent, agent_context::AgentContext, cancellation::Cancellation};
use psa_store::{MAX_BOARD_POST_BYTES, NewBoardPost};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{collections::HashMap, time::Duration};

/// Mention that delivers a post to every other agent on the board.
const EVERYONE: &str = "everyone";

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PostMessageArgs {
    message: String,
    /// Agent names from list_agents, or "everyone" for every other agent on the
    /// board. Mentioned agents get the post as a message. Omit to only post.
    #[serde(default)]
    mentions: Vec<String>,
}

pub struct PostMessage {
    handle: SessionMessaging,
}

/// Who a post mentions, resolved against the session's agents.
struct Mentions<'a> {
    everyone: bool,
    /// Individually mentioned names, deduplicated in the order given.
    names: Vec<String>,
    /// Agents to deliver to, without duplicates or the poster.
    recipients: Vec<&'a Agent>,
}

impl PostMessage {
    pub fn with_handle(handle: SessionMessaging) -> Self {
        Self { handle }
    }

    pub(crate) fn definition() -> ToolDefinition {
        ToolDefinition::for_type::<PostMessageArgs>(
            "post_message",
            "Post a message to this session's message board, where every agent with the board can read it. Mentioned agents also receive it as a message, and an idle one resumes work to handle it.",
            Some(false),
        )
    }

    async fn execute_typed(
        &self,
        args: PostMessageArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> ToolOutput {
        let handle = match require_messaging(&self.handle, context) {
            Ok(handle) => handle,
            Err(error) => return ToolOutput::error(prompts::text(error)),
        };
        if args.message.trim().is_empty() {
            return ToolOutput::error(prompts::text("message must be nonempty"));
        }
        if args.message.len() > MAX_BOARD_POST_BYTES {
            return ToolOutput::error(prompts::text(format!(
                "message exceeds {} KiB",
                MAX_BOARD_POST_BYTES / 1024
            )));
        }

        let operation = async {
            let _guard = handle.begin_operation()?;
            let agents = context
                .runtime()
                .list_agents(context.session().id)
                .await
                .map_err(|error| error.to_string())?;
            let mentions = resolve_mentions(context, &agents, &args.mentions).await?;

            let post = context
                .runtime()
                .add_board_post(NewBoardPost {
                    session_id: context.session().id,
                    sender: context.agent().id,
                    everyone: mentions.everyone,
                    mentions: mentions.names.clone(),
                    content: args.message.clone(),
                })
                .await
                .map_err(|error| error.to_string())?;

            let mut delivered = Vec::new();
            let mut failed = Vec::new();
            for recipient in &mentions.recipients {
                let header = if mentions.everyone {
                    format!("[Board post #{}, mentioning everyone]\n", post.id)
                } else {
                    format!("[Board post #{}, mentioning you]\n", post.id)
                };
                let sent = context
                    .runtime()
                    .send_subagent_message(
                        context.session().id,
                        recipient,
                        context.agent(),
                        prompts::text(format!("{header}{}", args.message)),
                    )
                    .await;
                match sent {
                    Ok(_) => {
                        handle.note_delivery(recipient.id);
                        delivered.push(recipient.name.as_str());
                    }
                    Err(error) => failed.push(format!("{}: {error}", recipient.name)),
                }
            }

            let mut report = format!("Posted #{} to the board.", post.id);
            if !delivered.is_empty() {
                report.push_str(&format!(" Delivered to {}.", delivered.join(", ")));
            }
            if mentions.everyone && mentions.recipients.is_empty() {
                report.push_str(" No other agent is on the board yet.");
            }
            if !failed.is_empty() {
                report.push_str(&format!(" Could not deliver to {}.", failed.join("; ")));
            }
            Ok(report)
        };
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => Err("Message post cancelled".into()),
            result = operation => result,
        };
        format_tool_output(result)
    }
}

/// Resolve every mention before anything is posted, so one bad name posts nothing.
async fn resolve_mentions<'a>(
    context: &AgentContext<'_>,
    agents: &'a [Agent],
    mentions: &[String],
) -> Result<Mentions<'a>, String> {
    let caller = context.agent().id;
    let mut resolved = Mentions {
        everyone: false,
        names: Vec::new(),
        recipients: Vec::new(),
    };
    for name in mentions {
        if name == EVERYONE {
            resolved.everyone = true;
            continue;
        }
        let agent = find_agent_by_name(agents, caller, name)?;
        if !resolved.names.contains(name) {
            resolved.names.push(name.clone());
            resolved.recipients.push(agent);
        }
    }
    if !resolved.everyone {
        return Ok(resolved);
    }

    let mut on_board: HashMap<AgentDefinitionId, bool> = HashMap::new();
    for agent in agents {
        if agent.id == caller
            || agent.hidden
            || resolved.recipients.iter().any(|known| known.id == agent.id)
        {
            continue;
        }
        let has_board = match on_board.get(&agent.definition_id) {
            Some(has_board) => *has_board,
            None => {
                let definition = context
                    .runtime()
                    .get_agent_definition(agent.definition_id)
                    .await
                    .map_err(|error| error.to_string())?;
                let has_board = definition
                    .bundles
                    .iter()
                    .any(|bundle| bundle.id() == BundleId::MessageBoard);
                on_board.insert(agent.definition_id, has_board);
                has_board
            }
        };
        if has_board {
            resolved.recipients.push(agent);
        }
    }
    Ok(resolved)
}

impl Tool for PostMessage {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::PostMessage
    }

    fn tool_definition(&self) -> ToolDefinition {
        Self::definition()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(2)
    }

    typed_tool_execute!(PostMessageArgs, execute_typed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    #[test]
    fn mentions_are_optional_names() {
        for value in [
            json!({"message":"hi"}),
            json!({"message":"hi","mentions":[]}),
            json!({"message":"hi","mentions":["everyone","worker"]}),
        ] {
            assert!(parse_tool_arguments::<PostMessageArgs>(value).is_ok());
        }
        for value in [
            json!({"mentions":["worker"]}),
            json!({"message":"hi","mentions":"worker"}),
            json!({"message":"hi","extra":0}),
        ] {
            assert!(parse_tool_arguments::<PostMessageArgs>(value).is_err());
        }
    }
}
