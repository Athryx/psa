//! Serves command shims on the probe's local socket, forwarding each invocation
//! to the server over the probe connection.

use super::{
    Cli,
    frames::{self, Exit, Ready, Request},
    scopes::ActiveScope,
};
use psa::api::probes::{Event, Operation};
use psa_shared::probe_transport::ProbeError;
use std::{io, os::unix::fs::FileTypeExt, os::unix::fs::MetadataExt, sync::Arc};
use tokio::{
    io::AsyncReadExt,
    net::{
        UnixListener, UnixStream,
        unix::{OwnedReadHalf, OwnedWriteHalf},
    },
};

/// Exit code for a command the caller's scope does not offer, as for a
/// command bash cannot find.
const UNAVAILABLE: i32 = 127;

pub async fn serve(cli: Arc<Cli>, listener: UnixListener) {
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.spawn(handle_client(Arc::clone(&cli), stream));
                }
                Err(error) => {
                    tracing::warn!(%error, "command socket accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            },
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

/// Why an invocation ended without the server's exit code.
struct Failure {
    message: Option<String>,
    code: i32,
}

impl Failure {
    fn new(message: impl Into<String>, code: i32) -> Self {
        Self {
            message: Some(message.into()),
            code,
        }
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::new(format!("psa: {error}"), 1)
    }
}

async fn handle_client(cli: Arc<Cli>, stream: UnixStream) {
    // The kernel reports the connecting process, which no caller can forge.
    let pid = stream
        .peer_cred()
        .ok()
        .and_then(|credentials| credentials.pid())
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 0);
    let (mut reader, mut writer) = stream.into_split();

    let code = match invoke(&cli, pid, &mut reader, &mut writer).await {
        Ok(code) => code,
        Err(failure) => {
            if let Some(mut message) = failure.message {
                message.push('\n');
                let _ = frames::write_frame(&mut writer, frames::STDERR, message.as_bytes()).await;
            }
            failure.code
        }
    };
    let _ = frames::write_json(&mut writer, frames::EXIT, &Exit { code }).await;
}

async fn invoke(
    cli: &Cli,
    pid: Option<u32>,
    reader: &mut OwnedReadHalf,
    writer: &mut OwnedWriteHalf,
) -> Result<i32, Failure> {
    let request = match frames::read_frame(reader).await? {
        Some((frames::REQUEST, payload)) => frames::parse_json::<Request>(&payload)?,
        _ => return Err(Failure::new("psa: invalid command request", 1)),
    };

    // Processes outside any agent's bash session see the same answer as an
    // agent without the command.
    let unavailable = || {
        Failure::new(
            format!("{}: command is not available to this agent", request.name),
            UNAVAILABLE,
        )
    };
    let pid = pid.ok_or_else(unavailable)?;
    let scope = cli.scopes.resolve(pid).await.ok_or_else(unavailable)?;
    if !scope.commands.contains(&request.name) {
        return Err(unavailable());
    }

    let connection = cli
        .connection()
        .ok_or_else(|| Failure::new("psa: the probe is not connected to the server", 1))?;
    let stdin = reads_piped_input(pid, &scope).await;
    let operation = Operation::InvokeCommand {
        scope: scope.id.clone(),
        name: request.name,
        args: request.args,
        cwd: request.cwd,
        stdin,
    };
    let mut call = connection
        .start(operation)
        .await
        .map_err(|error| Failure::new(format!("psa: {error}"), 1))?;
    frames::write_json(writer, frames::READY, &Ready { stdin }).await?;

    if stdin {
        loop {
            match frames::read_frame(reader).await? {
                Some((frames::STDIN, bytes)) => {
                    call.sender.write(0, &bytes).await.map_err(remote)?
                }
                Some((frames::STDIN_END, _)) => break,
                // The shim went away; dropping the call cancels the command.
                _ => {
                    return Err(Failure {
                        message: None,
                        code: 1,
                    });
                }
            }
        }
        call.sender.close_stdin().await.map_err(remote)?;
    }

    // The shim sends nothing more, so a readable socket means it went away.
    let mut probe = [0u8; 1];
    loop {
        let event = tokio::select! {
            event = call.next_event() => event,
            _ = reader.read(&mut probe) => return Err(Failure { message: None, code: 1 }),
        };
        match event {
            Ok(Event::Data { stream: 1, bytes }) => {
                frames::write_frame(writer, frames::STDOUT, &bytes).await?;
            }
            Ok(Event::Data { stream: 2, bytes }) => {
                frames::write_frame(writer, frames::STDERR, &bytes).await?;
            }
            Ok(Event::Complete { status }) => {
                return Ok(status.and_then(|status| status.code).unwrap_or(1));
            }
            Ok(_) => {}
            Err(ProbeError::Remote { code, message }) if code == "command_unavailable" => {
                return Err(Failure::new(message, UNAVAILABLE));
            }
            Err(error) => return Err(remote(error)),
        }
    }
}

fn remote(error: ProbeError) -> Failure {
    Failure::new(format!("psa: {error}"), 1)
}

/// Whether the caller's input is something piped or redirected into it,
/// rather than the bash session's own input, which stays open while the
/// session runs, or a terminal.
async fn reads_piped_input(pid: u32, scope: &ActiveScope) -> bool {
    let Ok(input) = tokio::fs::metadata(format!("/proc/{pid}/fd/0")).await else {
        return false;
    };
    if input.file_type().is_char_device() {
        return false;
    }
    match tokio::fs::metadata(format!("/proc/{}/fd/0", scope.root)).await {
        Ok(session) => (session.dev(), session.ino()) != (input.dev(), input.ino()),
        Err(_) => true,
    }
}
