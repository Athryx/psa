//! Pi-compatible directory listing on the session probe.
use super::{
    Tool, ToolOutput, ToolSystemPrompt, file_ops,
    search_ops::{self, MAX_BYTES},
    typed_tool_execute,
};
use crate::prompts;
use llm_api::api::ToolDefinition;
use psa::api::probes::DirectoryEntry;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_shared::probe_transport::ProbeError;
use schemars::JsonSchema;
use serde::Deserialize;
use std::{path::Path, time::Duration};

const DEFAULT_LIMIT: usize = 500;

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct LsArgs {
    /// Directory to list (default: current directory)
    #[serde(default)]
    path: Option<String>,
    /// Maximum number of entries to return (default: 500)
    #[serde(default, deserialize_with = "search_ops::deserialize_number")]
    #[schemars(with = "u64")]
    limit: Option<f64>,
}

pub struct Ls;

impl Ls {
    async fn execute_typed(
        &self,
        arguments: LsArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> ToolOutput {
        let probe = match context.probe() {
            Ok(probe) => probe,
            Err(error) => return probe_error(&error),
        };
        let input = arguments.path.as_deref().unwrap_or(".");
        let limit = search_ops::effective_limit(arguments.limit, DEFAULT_LIMIT);

        let listing = async {
            let path =
                file_ops::resolve_path(probe, input, &context.session().working_directory).await?;
            let entries = probe.list_dir(&path).await;
            Ok::<_, ProbeError>((path, entries))
        };
        let (path, entries) = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return ToolOutput::error(prompts::tool_interrupted()),
            result = listing => match result {
                Ok(result) => result,
                Err(error) => return probe_error(&error),
            },
        };
        let entries = match entries {
            Ok(entries) => entries,
            Err(error) => return list_error(&error, &path),
        };
        ToolOutput::success(prompts::text(format_listing(entries, limit)))
    }
}

/// Pi's listing: case-insensitive name order, `/` after directories, an
/// entry limit, and head truncation at 50 KiB, with notices for both.
fn format_listing(mut entries: Vec<DirectoryEntry>, limit: usize) -> String {
    if entries.is_empty() {
        return "(empty directory)".into();
    }
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    let limit_reached = entries.len() > limit;
    let lines: Vec<String> = entries
        .into_iter()
        .take(limit)
        .map(|entry| match entry.kind.as_str() {
            "directory" => format!("{}/", entry.name),
            _ => entry.name,
        })
        .collect();

    let (mut output, truncated) = search_ops::truncate_head(&lines);
    let mut notices = Vec::new();
    if limit_reached {
        notices.push(format!(
            "{limit} entries limit reached. Use limit={} for more",
            limit.saturating_mul(2)
        ));
    }
    if truncated {
        notices.push(format!(
            "{} limit reached",
            search_ops::format_size(MAX_BYTES)
        ));
    }
    search_ops::append_notices(&mut output, &notices);
    output
}

fn list_error(error: &ProbeError, path: &Path) -> ToolOutput {
    let message = match file_ops::parse_remote_error_code(error) {
        Some("ENOENT") => format!("Path not found: {}", path.display()),
        Some("ENOTDIR") => format!("Not a directory: {}", path.display()),
        _ => format!(
            "Cannot read directory: {}",
            file_ops::format_io_error(error, path, "scandir")
        ),
    };
    ToolOutput::error(prompts::text(
        prompts::truncate_middle(&message, 4096).into_owned(),
    ))
}

fn probe_error(error: &ProbeError) -> ToolOutput {
    ToolOutput::error(prompts::text(
        prompts::truncate_middle(&error.to_string(), 4096).into_owned(),
    ))
}

impl Tool for Ls {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::Ls
    }

    fn tool_definition(&self) -> ToolDefinition {
        ToolDefinition::for_type::<LsArgs>(
            "ls",
            "List directory contents. Returns entries sorted alphabetically, with '/' suffix for directories. Includes dotfiles. Output is truncated to 500 entries or 50KB (whichever is hit first).",
            Some(false),
        )
    }

    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("List directory contents".into()),
            rules: vec![],
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }

    typed_tool_execute!(LsArgs, execute_typed);
}

#[cfg(test)]
#[path = "../tests/tools/ls/tests.rs"]
mod tests;
