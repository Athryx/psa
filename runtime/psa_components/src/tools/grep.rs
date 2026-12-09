//! Pi-compatible content search using the probe's bundled ripgrep.
use super::{
    Tool, ToolOutput, ToolSystemPrompt, file_ops,
    search_ops::{self, Flow, MAX_BYTES, PathKind},
    typed_tool_execute,
};
use crate::prompts;
use base64::Engine;
use llm_api::api::ToolDefinition;
use psa::api::probes::Command;
use psa_agents::{agent_context::AgentContext, cancellation::Cancellation};
use psa_shared::probe_transport::ProbeError;
use schemars::JsonSchema;
use serde::Deserialize;
use std::{path::Path, time::Duration};

const DEFAULT_LIMIT: usize = 100;
/// Pi's `GREP_MAX_LINE_LENGTH`, in characters.
const MAX_LINE_CHARS: usize = 500;

#[derive(Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct GrepArgs {
    /// Search pattern (regex or literal string)
    pattern: String,
    /// Directory or file to search (default: current directory)
    #[serde(default)]
    path: Option<String>,
    /// Filter files by glob pattern relative to path, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth
    #[serde(default)]
    glob: Option<String>,
    /// Case-insensitive search (default: false)
    #[serde(default)]
    ignore_case: Option<bool>,
    /// Treat pattern as literal string instead of regex (default: false)
    #[serde(default)]
    literal: Option<bool>,
    /// Number of lines to show before and after each match (default: 0)
    #[serde(default, deserialize_with = "search_ops::deserialize_number")]
    #[schemars(with = "u64")]
    context: Option<f64>,
    /// Maximum number of matches to return (default: 100)
    #[serde(default, deserialize_with = "search_ops::deserialize_number")]
    #[schemars(with = "u64")]
    limit: Option<f64>,
}

pub struct Grep;

impl Grep {
    async fn execute_typed(
        &self,
        arguments: GrepArgs,
        context: &mut AgentContext<'_>,
        mut cancellation: Cancellation,
    ) -> ToolOutput {
        let probe = match context.probe() {
            Ok(probe) => probe,
            Err(error) => return probe_error(&error),
        };
        let cwd = context.session().working_directory.clone();
        let input = arguments.path.clone().unwrap_or_else(|| ".".into());

        let search = async {
            let path = file_ops::resolve_path(probe, &input, &cwd).await?;
            let kind = search_ops::read_path_kind(probe, &path).await?;
            if kind == PathKind::Missing {
                return Ok(Err(format!("Path not found: {}", path.display())));
            }
            let mut collector = Collector::new(&arguments, kind == PathKind::Directory);
            let command = build_command(&arguments, &path, &cwd, collector.directory);
            let exit =
                search_ops::run_lines(probe, command, |line| collector.push_event(line)).await?;
            Ok::<_, ProbeError>(collector.finish(exit))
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

fn context_lines(arguments: &GrepArgs) -> u64 {
    match arguments.context {
        Some(context) if context > 0.0 => context.floor().min(1e15) as u64,
        _ => 0,
    }
}

/// Pi's ripgrep invocation. A directory search runs inside the directory and
/// searches `.`, because rg roots `--glob` at its working directory.
fn build_command(arguments: &GrepArgs, path: &Path, cwd: &Path, directory: bool) -> Command {
    let mut args: Vec<String> = [
        "--no-config",
        "--json",
        "--line-number",
        "--color=never",
        "--hidden",
    ]
    .map(String::from)
    .to_vec();
    if arguments.ignore_case == Some(true) {
        args.push("--ignore-case".into());
    }
    if arguments.literal == Some(true) {
        args.push("--fixed-strings".into());
    }
    if let Some(glob) = &arguments.glob {
        // rg never matches a leading "./"; "!" negates.
        let (negation, rest) = match glob.strip_prefix('!') {
            Some(rest) => ("!", rest),
            None => ("", glob.as_str()),
        };
        let mut rest = rest;
        while let Some(stripped) = rest.strip_prefix("./") {
            rest = stripped;
        }
        args.push("--glob".into());
        args.push(format!("{negation}{rest}"));
    }
    let context = context_lines(arguments);
    if context > 0 {
        args.push("--context".into());
        args.push(context.to_string());
    }
    args.push("--".into());
    args.push(arguments.pattern.clone());

    if directory {
        args.push(".".into());
        Command::new("rg", path).args(args)
    } else {
        args.push(path.to_string_lossy().into_owned());
        Command::new("rg", cwd).args(args)
    }
}

/// Accumulates ripgrep JSON events into Pi's output, applying its match limit:
/// the last allowed match keeps its trailing context, and only one more match
/// proves that results were cut off.
struct Collector {
    directory: bool,
    limit: usize,
    context: u64,
    lines: Vec<String>,
    output_bytes: usize,
    matches: usize,
    limit_hit: bool,
    limit_reached: bool,
    trailing_context_end: u64,
    last_file: Option<String>,
    lines_truncated: bool,
}

impl Collector {
    fn new(arguments: &GrepArgs, directory: bool) -> Self {
        Self {
            directory,
            limit: search_ops::effective_limit(arguments.limit, DEFAULT_LIMIT),
            context: context_lines(arguments),
            lines: Vec::new(),
            output_bytes: 0,
            matches: 0,
            limit_hit: false,
            limit_reached: false,
            trailing_context_end: 0,
            last_file: None,
            lines_truncated: false,
        }
    }

    fn push_event(&mut self, line: &[u8]) -> Flow {
        let Some(event) = parse_event(line) else {
            return Flow::Continue;
        };
        if !self.limit_hit {
            self.push_line(&event);
            if !event.is_match {
                return Flow::Continue;
            }
            self.matches += 1;
            if self.matches >= self.limit {
                self.limit_hit = true;
                self.trailing_context_end = event.line_number.saturating_add(self.context);
            }
            return Flow::Continue;
        }

        let in_window = self.last_file.as_deref() == Some(event.path.as_str())
            && event.line_number <= self.trailing_context_end;
        // A match inside the last match's trailing context is shown as context.
        if in_window {
            self.push_line(&RgLine {
                is_match: false,
                ..event.clone()
            });
        }
        if event.is_match {
            self.limit_reached = true;
        }
        if self.limit_reached && !(in_window && event.line_number < self.trailing_context_end) {
            return Flow::Stop;
        }
        Flow::Continue
    }

    fn push_line(&mut self, event: &RgLine) {
        self.last_file = Some(event.path.clone());
        let path = self.format_path(&event.path);
        // Strip only the line terminator; a lone CR inside a line is content.
        let text = event.text.strip_suffix('\n').unwrap_or(&event.text);
        let text = text.strip_suffix('\r').unwrap_or(text);
        let text = match text.char_indices().nth(MAX_LINE_CHARS) {
            Some((end, _)) => {
                self.lines_truncated = true;
                format!("{}... [truncated]", &text[..end])
            }
            None => text.to_owned(),
        };
        let line = if event.is_match {
            format!("{path}:{}: {text}", event.line_number)
        } else {
            format!("{path}-{}- {text}", event.line_number)
        };
        // Head truncation drops everything past the cap, so stop storing there.
        if self.output_bytes <= MAX_BYTES + 1 {
            self.output_bytes += line.len() + 1;
            self.lines.push(line);
        }
    }

    /// Paths relative to a searched directory; a searched file's base name.
    fn format_path(&self, path: &str) -> String {
        if self.directory {
            let mut relative = path;
            while let Some(rest) = relative.strip_prefix("./") {
                relative = rest;
            }
            if !relative.is_empty() && relative != "." && !relative.starts_with("..") {
                return relative.to_owned();
            }
        }
        Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_owned())
    }

    fn finish(self, exit: search_ops::LinesExit) -> Result<String, String> {
        if !exit.stopped && !matches!(exit.code, Some(0 | 1)) {
            let stderr = exit.stderr.trim();
            return Err(if stderr.is_empty() {
                match exit.code {
                    Some(code) => format!("ripgrep exited with code {code}"),
                    None => "ripgrep exited with code null".into(),
                }
            } else {
                stderr.to_owned()
            });
        }
        if self.matches == 0 {
            return Ok("No matches found".into());
        }

        let (mut output, truncated) = search_ops::truncate_head(&self.lines);
        let mut notices = Vec::new();
        if self.limit_reached {
            notices.push(format!(
                "{} matches limit reached. Use limit={} for more, or refine pattern",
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
        if self.lines_truncated {
            notices.push(format!(
                "Some lines truncated to {MAX_LINE_CHARS} chars. Use read tool to see full lines"
            ));
        }
        search_ops::append_notices(&mut output, &notices);
        Ok(output)
    }
}

/// One `match` or `context` line from ripgrep's JSON output.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RgLine {
    is_match: bool,
    path: String,
    line_number: u64,
    text: String,
}

#[derive(Deserialize)]
struct RgEvent {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    data: Option<RgData>,
}

#[derive(Deserialize)]
struct RgData {
    #[serde(default)]
    path: Option<RgText>,
    #[serde(default)]
    lines: Option<RgText>,
    #[serde(default)]
    line_number: Option<u64>,
}

/// Ripgrep text: UTF-8 in `text`, other data base64-encoded in `bytes`.
#[derive(Deserialize)]
struct RgText {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    bytes: Option<String>,
}

impl RgText {
    fn decode(&self) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        self.bytes
            .as_deref()
            .and_then(|bytes| base64::engine::general_purpose::STANDARD.decode(bytes).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default()
    }
}

fn parse_event(line: &[u8]) -> Option<RgLine> {
    let event: RgEvent = serde_json::from_slice(line).ok()?;
    let is_match = match event.kind.as_str() {
        "match" => true,
        "context" => false,
        _ => return None,
    };
    let data = event.data?;
    let path = data.path.as_ref().map(RgText::decode).unwrap_or_default();
    let line_number = data.line_number?;
    if path.is_empty() {
        return None;
    }
    Some(RgLine {
        is_match,
        path,
        line_number,
        text: data.lines.as_ref().map(RgText::decode).unwrap_or_default(),
    })
}

fn probe_error(error: &ProbeError) -> ToolOutput {
    ToolOutput::error(prompts::text(
        prompts::truncate_middle(&error.to_string(), 4096).into_owned(),
    ))
}

impl Tool for Grep {
    fn id(&self) -> psa::api::ToolId {
        psa::api::ToolId::Grep
    }

    fn tool_definition(&self) -> ToolDefinition {
        ToolDefinition::for_type::<GrepArgs>(
            "grep",
            "Search file contents for a pattern. Returns matching lines with file paths and line numbers. Respects .gitignore. Output is truncated to 100 matches or 50KB (whichever is hit first). Long lines are truncated to 500 chars.",
            Some(false),
        )
    }

    fn system_prompt(&self) -> ToolSystemPrompt {
        ToolSystemPrompt {
            tools: Some("Search file contents for patterns (respects .gitignore)".into()),
            rules: vec![],
        }
    }

    fn cancellation_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }

    typed_tool_execute!(GrepArgs, execute_typed);
}

#[cfg(test)]
#[path = "../tests/tools/grep/tests.rs"]
mod tests;
