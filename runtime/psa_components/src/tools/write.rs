use super::{
    ToolSystemPrompt,
    file_ops::{format_io_error, lock_file, resolve_path, write_bytes},
};
use crate::agent_functions::{AgentFunction, CodeModeSurface, FunctionError, ToolSurface};
use psa::api::ToolId;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_shared::probe_transport::ProbeError;
use schemars::JsonSchema;
use serde::Deserialize;
use std::{path::Path, time::Duration};

pub struct Write;

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct WriteArgs {
    /// Path to the file to write (relative or absolute)
    path: String,
    /// Content to write to the file
    content: String,
}

impl AgentFunction for Write {
    type Input = WriteArgs;
    type Output = String;

    fn id(&self) -> ToolId {
        ToolId::Write
    }

    fn name(&self) -> &'static str {
        "write"
    }

    fn description(&self) -> String {
        "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.".into()
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(3)
    }

    async fn execute(
        &self,
        arguments: WriteArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        let probe = context
            .probe()
            .map_err(|error| write_error(&error, Path::new(&arguments.path), "open"))?;

        let path = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            result = resolve_path(probe, &arguments.path, &context.session().working_directory) => {
                result.map_err(|error| write_error(&error, Path::new(&arguments.path), "open"))?
            }
        };

        // Share the mutation queue with edit; cancellation also interrupts lock waits.
        let _guard = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            guard = lock_file(context.session().probe_id, &path) => guard,
        };

        let parent = path.parent().unwrap_or(&path);
        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            result = probe.create_dir(parent) => {
                result.map_err(|error| write_error(&error, parent, "mkdir"))?;
            }
        }

        tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(FunctionError::cancelled()),
            result = write_bytes(probe, &path, arguments.content.as_bytes()) => {
                result.map_err(|error| write_error(&error, &path, "open"))?;
            }
        }

        Ok(format!("Successfully wrote to {}", arguments.path))
    }
}

impl ToolSurface for Write {
    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Create or overwrite files".into()),
            rules: vec!["Use write only for new files or complete rewrites.".into()],
        }
    }
}

impl CodeModeSurface for Write {
    fn is_async(&self) -> bool {
        true
    }
}

// The shared formatter bounds errors to 50 KiB on UTF-8 boundaries.
fn write_error(error: &ProbeError, path: &Path, operation: &str) -> FunctionError {
    FunctionError::failed(format_io_error(error, path, operation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::Tool;
    use llm_api::api::parse_tool_arguments;
    use serde_json::json;

    #[test]
    fn schema_and_prompts_match_pi() {
        let definition = Tool::definition(&Write);
        let parameters = serde_json::to_value(&definition.parameters).unwrap();

        assert_eq!(definition.name, "write");
        assert_eq!(
            definition.description,
            "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories."
        );
        assert_eq!(definition.strict, Some(false));
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["path", "content"]));
        assert_eq!(parameters["properties"]["path"]["type"], "string");
        assert_eq!(parameters["properties"]["content"]["type"], "string");
        assert_eq!(
            parameters["properties"]["path"]["description"],
            "Path to the file to write (relative or absolute)"
        );
        assert_eq!(
            parameters["properties"]["content"]["description"],
            "Content to write to the file"
        );
        assert_eq!(
            Tool::system_prompt(&Write),
            ToolSystemPrompt {
                tools: Some("Create or overwrite files".into()),
                rules: vec!["Use write only for new files or complete rewrites.".into()],
            }
        );
        assert_eq!(Tool::cancellation_timeout(&Write), Duration::from_secs(3));
        assert!(
            definition
                .parameters
                .validate_openai_parameters(definition.strict)
                .is_ok()
        );
    }

    #[test]
    fn arguments_require_two_strings_and_allow_extra_fields() {
        let arguments = parse_tool_arguments::<WriteArgs>(json!({
            "path": "@nested/文件.txt",
            "content": "hello\n世界"
        }))
        .unwrap();
        assert_eq!(arguments.path, "@nested/文件.txt");
        assert_eq!(arguments.content, "hello\n世界");
        assert!(parse_tool_arguments::<WriteArgs>(json!({"path": "", "content": ""})).is_ok());
        assert!(
            parse_tool_arguments::<WriteArgs>(
                json!({"path": "file", "content": "text", "extra": true})
            )
            .is_ok()
        );

        for arguments in [
            json!({}),
            json!({"path": "file"}),
            json!({"content": "text"}),
            json!({"path": null, "content": "text"}),
            json!({"path": "file", "content": null}),
            json!({"path": 1, "content": "text"}),
            json!({"path": "file", "content": ["text"]}),
            json!([]),
            json!(null),
        ] {
            assert!(parse_tool_arguments::<WriteArgs>(arguments).is_err());
        }
    }

    #[test]
    fn error_preview_is_byte_bounded_and_retains_unicode_ends() {
        let error = ProbeError::Protocol(format!("start{}end", "界".repeat(30_000)));
        let block = write_error(&error, Path::new("/tmp/文件"), "open");
        let full = format_io_error(&error, Path::new("/tmp/文件"), "open");
        assert!(block.message.len() <= 50 * 1024);
        assert!(block.message.contains("[... middle truncated ...]"));
        assert!(block.message.starts_with(&full[..full.find('界').unwrap()]));
        assert!(
            block
                .message
                .ends_with(&full[full.rfind('界').unwrap() + '界'.len_utf8()..])
        );
    }
}
