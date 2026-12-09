//! Probe plumbing shared by the ls, grep, and find tools: path kinds, streamed
//! process output read line by line, and Pi's head truncation of listings.

use psa::api::probes::{Command, Event, ExitStatus, Stdio};
use psa_agents::probes::ProbeHandle;
use psa_shared::probe_transport::ProbeError;
use std::path::Path;

/// Pi's `DEFAULT_MAX_BYTES`: listing output keeps complete lines up to 50 KiB.
pub(super) const MAX_BYTES: usize = 50 * 1024;

/// A single output line longer than this is dropped rather than buffered, so a
/// minified file cannot grow the line buffer without bound.
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// Error output kept for failure messages.
const MAX_STDERR_BYTES: usize = 16 * 1024;

/// What a path names on the probe, following symlinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathKind {
    Directory,
    Other,
    Missing,
}

pub(super) async fn read_path_kind(
    probe: &ProbeHandle,
    path: &Path,
) -> Result<PathKind, ProbeError> {
    // The path is a positional argument; nothing is interpolated into shell source.
    let status = run_status(
        probe,
        Command::new("sh", "/").args([
            "-c",
            "if [ -d \"$1\" ]; then exit 0; elif [ -e \"$1\" ]; then exit 3; else exit 4; fi",
            "search",
            path.to_str().unwrap_or(""),
        ]),
    )
    .await?;
    match status.and_then(|status| status.code) {
        Some(0) => Ok(PathKind::Directory),
        Some(3) => Ok(PathKind::Other),
        Some(4) => Ok(PathKind::Missing),
        _ => Err(ProbeError::Protocol("could not inspect search path".into())),
    }
}

/// Whether `path` or one of its ancestors contains a `.git` entry.
pub(super) async fn is_inside_git_repository(
    probe: &ProbeHandle,
    path: &Path,
) -> Result<bool, ProbeError> {
    let status = run_status(
        probe,
        Command::new("sh", "/").args([
            "-c",
            "d=$1; while :; do [ -e \"$d/.git\" ] && exit 0; [ \"$d\" = / ] && exit 1; d=$(dirname \"$d\"); done",
            "find",
            path.to_str().unwrap_or("/"),
        ]),
    )
    .await?;
    Ok(status.is_some_and(|status| status.code == Some(0)))
}

async fn run_status(
    probe: &ProbeHandle,
    command: Command,
) -> Result<Option<ExitStatus>, ProbeError> {
    let command = command
        .stdin(Stdio::Null)
        .stdout(Stdio::Null)
        .stderr(Stdio::Null);
    let mut call = probe.spawn(command).await?;
    loop {
        match call.next_event().await? {
            Event::Complete { status } => return Ok(status),
            Event::Cancelled => return Err(ProbeError::Protocol("search cancelled".into())),
            _ => {}
        }
    }
}

/// Whether a line consumer wants more output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flow {
    Continue,
    Stop,
}

/// How a line-streamed process ended.
pub(super) struct LinesExit {
    /// Exit code; `None` when killed by a signal or stopped early.
    pub code: Option<i32>,
    /// True when the consumer stopped the process before it finished.
    pub stopped: bool,
    pub stderr: String,
}

/// Run `command` on the probe and pass each complete stdout line, without its
/// terminator, to `on_line`. Returning [`Flow::Stop`] kills the process. Error
/// output is retained up to a bound for failure messages. Dropping the future
/// cancels the remote process.
pub(super) async fn run_lines(
    probe: &ProbeHandle,
    command: Command,
    mut on_line: impl FnMut(&[u8]) -> Flow,
) -> Result<LinesExit, ProbeError> {
    let mut call = probe.spawn(command.stdin(Stdio::Null)).await?;
    let mut pending = Vec::new();
    let mut overlong = false;
    let mut stderr = Vec::new();

    loop {
        match call.next_event().await? {
            Event::Data { stream: 1, bytes } => {
                let mut rest = bytes.as_slice();
                while let Some(end) = rest.iter().position(|&byte| byte == b'\n') {
                    let fits = !overlong && pending.len() + end <= MAX_LINE_BYTES;
                    let flow = if fits {
                        pending.extend_from_slice(&rest[..end]);
                        on_line(&pending)
                    } else {
                        Flow::Continue
                    };
                    pending.clear();
                    overlong = false;
                    rest = &rest[end + 1..];
                    if flow == Flow::Stop {
                        let _ = call.kill().await;
                        return Ok(LinesExit {
                            code: None,
                            stopped: true,
                            stderr: String::from_utf8_lossy(&stderr).into_owned(),
                        });
                    }
                }
                if overlong || pending.len() + rest.len() > MAX_LINE_BYTES {
                    pending.clear();
                    overlong = true;
                } else {
                    pending.extend_from_slice(rest);
                }
            }
            Event::Data { stream: 2, bytes } => {
                let room = MAX_STDERR_BYTES.saturating_sub(stderr.len());
                stderr.extend_from_slice(&bytes[..bytes.len().min(room)]);
            }
            Event::Complete { status } => {
                if !pending.is_empty() && !overlong {
                    on_line(&pending);
                }
                return Ok(LinesExit {
                    code: status.and_then(|status| status.code),
                    stopped: false,
                    stderr: String::from_utf8_lossy(&stderr).into_owned(),
                });
            }
            Event::Cancelled => return Err(ProbeError::Protocol("search cancelled".into())),
            _ => {}
        }
    }
}

/// Pi's `truncateHead` without a line limit: the complete leading lines whose
/// bytes, with separating newlines, fit in [`MAX_BYTES`]. Returns the kept text
/// and whether anything was dropped.
pub(super) fn truncate_head(lines: &[String]) -> (String, bool) {
    let mut output = String::new();
    for (index, line) in lines.iter().enumerate() {
        let separator = usize::from(index > 0);
        if output.len() + separator + line.len() > MAX_BYTES {
            return (output, true);
        }
        if index > 0 {
            output.push('\n');
        }
        output.push_str(line);
    }
    (output, false)
}

/// Pi's `formatSize`.
pub(super) fn format_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Append Pi's bracketed notices, joined by ". ", after a blank line.
pub(super) fn append_notices(output: &mut String, notices: &[String]) {
    if !notices.is_empty() {
        output.push_str(&format!("\n\n[{}]", notices.join(". ")));
    }
}

/// Deserialize a JSON number for an optional numeric argument; explicit null
/// is rejected, as Pi's schema rejects it.
pub(super) fn deserialize_number<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<f64>, D::Error> {
    <f64 as serde::Deserialize>::deserialize(deserializer).map(Some)
}

/// Pi's numeric limit handling: `Math.max(1, Math.floor(limit ?? default))`.
pub(super) fn effective_limit(limit: Option<f64>, default: usize) -> usize {
    match limit {
        Some(limit) if limit.is_finite() => limit.floor().max(1.0).min(1e9) as usize,
        Some(limit) if limit > 0.0 => 1_000_000_000,
        Some(_) => 1,
        None => default,
    }
}

#[cfg(test)]
#[path = "../tests/tools/search_ops/tests.rs"]
mod tests;
