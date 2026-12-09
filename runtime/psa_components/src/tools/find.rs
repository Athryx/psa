//! Pi-compatible file search by glob using the probe's bundled fd.
use super::{
    Tool, ToolOutput, ToolSystemPrompt, file_ops,
    search_ops::{self, Flow, MAX_BYTES},
    typed_tool_execute,
};
use crate::prompts;
use llm_api::api::ToolDefinition;
use psa::api::probes::Command;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_shared::probe_transport::ProbeError;
use schemars::JsonSchema;
use serde::Deserialize;
use std::{path::Path, time::Duration};

const DEFAULT_LIMIT: usize = 1000;

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
struct FindArgs {
    /// Glob pattern relative to the search directory, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth
    pattern: String,
    /// Directory to search in (default: current directory)
    #[serde(default)]
    path: Option<String>,
    /// Maximum number of results (default: 1000)
    #[serde(default, deserialize_with = "search_ops::deserialize_number")]
    #[schemars(with = "u64")]
    limit: Option<f64>,
}

pub struct Find;

impl Find {
    async fn execute_typed(
        &self,
        arguments: FindArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> ToolOutput {
        let probe = match context.probe() {
            Ok(probe) => probe,
            Err(error) => return probe_error(&error),
        };
        let cwd = context.session().working_directory.clone();
        let input = arguments.path.as_deref().unwrap_or(".");
        let limit = search_ops::effective_limit(arguments.limit, DEFAULT_LIMIT);

        let search = async {
            let path = file_ops::resolve_path(probe, input, &cwd).await?;
            let in_repository = search_ops::is_inside_git_repository(probe, &path).await?;
            let command = build_command(&arguments.pattern, &path, limit, in_repository);
            let mut results = Results::new(&path, limit);
            let exit = search_ops::run_lines(probe, command, |line| results.push(line)).await?;
            Ok::<_, ProbeError>(results.finish(exit))
        };
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return ToolOutput::error(prompts::tool_interrupted()),
            result = search => result,
        };
        match result {
            Ok(Ok(text)) => ToolOutput::success(prompts::text(text)),
            Ok(Err(message)) => ToolOutput::error(prompts::text(
                prompts::truncate_middle(&message, 4096).into_owned(),
            )),
            Err(error) => probe_error(&error),
        }
    }
}

/// Pi's fd invocation. A pattern containing `/` matches full paths, and a
/// relative one is anchored at the search path. Smart case is decided by the
/// pattern alone. One result past the limit tells exactly N from more than N.
fn build_command(pattern: &str, path: &Path, limit: usize, in_repository: bool) -> Command {
    let mut args: Vec<String> = vec!["--color=never".into(), "--hidden".into()];
    // fd ignores .gitignore outside git repositories unless told otherwise.
    if !in_repository {
        args.push("--no-require-git".into());
    }

    let mut pattern = pattern;
    while let Some(rest) = pattern.strip_prefix("./") {
        pattern = rest;
    }
    let is_path_pattern = pattern.contains('/');
    let ignore_case = pattern == pattern.to_lowercase();
    let mut pattern = pattern.to_owned();

    args.push("--glob".into());
    args.push("--max-results".into());
    args.push(limit.saturating_add(1).to_string());
    if is_path_pattern {
        args.push("--full-path".into());
    }
    if is_path_pattern && !pattern.starts_with('/') {
        let root = path.to_string_lossy();
        pattern = format!("{}/{pattern}", escape_glob(root.trim_end_matches('/')));
        if ignore_case {
            args.push("--ignore-case".into());
        }
    }
    args.push("--".into());
    args.push(pattern);
    args.push(path.to_string_lossy().into_owned());
    Command::new("fd", path).args(args)
}

fn escape_glob(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']' | '{' | '}') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Pi's `relativizeFindResultPath`: relative to the search root, keeping a
/// trailing `/`.
fn relativize(result: &str, root: &Path) -> String {
    let trailing = result.ends_with('/');
    let path = Path::new(result);
    let relative = match path.strip_prefix(root) {
        Ok(relative) => relative.to_string_lossy().into_owned(),
        Err(_) => result.to_owned(),
    };
    if trailing && !relative.ends_with('/') {
        format!("{relative}/")
    } else {
        relative
    }
}

struct Results<'a> {
    root: &'a Path,
    limit: usize,
    lines: Vec<String>,
    count: usize,
    output_bytes: usize,
    limit_reached: bool,
}

impl<'a> Results<'a> {
    fn new(root: &'a Path, limit: usize) -> Self {
        Self {
            root,
            limit,
            lines: Vec::new(),
            count: 0,
            output_bytes: 0,
            limit_reached: false,
        }
    }

    fn push(&mut self, line: &[u8]) -> Flow {
        let line = String::from_utf8_lossy(line);
        let line = line.strip_suffix('\r').unwrap_or(&line).trim();
        if line.is_empty() {
            return Flow::Continue;
        }
        if self.count == self.limit {
            self.limit_reached = true;
            return Flow::Stop;
        }
        self.count += 1;
        // Head truncation drops everything past the cap, so stop storing there.
        if self.output_bytes <= MAX_BYTES + 1 {
            let result = relativize(line, self.root);
            self.output_bytes += result.len() + 1;
            self.lines.push(result);
        }
        Flow::Continue
    }

    fn finish(self, exit: search_ops::LinesExit) -> Result<String, String> {
        if !exit.stopped && exit.code != Some(0) && self.count == 0 {
            let stderr = exit.stderr.trim();
            return Err(if stderr.is_empty() {
                match exit.code {
                    Some(code) => format!("fd exited with code {code}"),
                    None => "fd exited with code null".into(),
                }
            } else {
                stderr.to_owned()
            });
        }
        if self.count == 0 {
            return Ok("No files found matching pattern".into());
        }

        let (mut output, truncated) = search_ops::truncate_head(&self.lines);
        let mut notices = Vec::new();
        if self.limit_reached {
            notices.push(format!(
                "{} results limit reached. Use limit={} for more, or refine pattern",
                self.limit,
                self.limit.saturating_mul(2)
            ));
        }
        if truncated {
            notices.push(format!(
                "{} limit reached",
                search_ops::format_size(MAX_BYTES)
            ));
        }
        search_ops::append_notices(&mut output, &notices);
        Ok(output)
    }
}

fn probe_error(error: &ProbeError) -> ToolOutput {
    ToolOutput::error(prompts::text(
        prompts::truncate_middle(&error.to_string(), 4096).into_owned(),
    ))
}

impl Tool for Find {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::Find
    }

    fn tool_definition(&self) -> ToolDefinition {
        ToolDefinition::for_type::<FindArgs>(
            "find",
            "Search for files by glob pattern. Returns matching file paths relative to the search directory. Respects .gitignore. Output is truncated to 1000 results or 50KB (whichever is hit first).",
            Some(false),
        )
    }

    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Find files by glob pattern (respects .gitignore)".into()),
            rules: vec![],
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }

    typed_tool_execute!(FindArgs, execute_typed);
}

#[cfg(test)]
#[path = "../tests/tools/find/tests.rs"]
mod tests;
