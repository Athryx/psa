//! The command side of the probe executable: run under a command link's name,
//! it forwards its arguments and input to the probe and relays the result.

use super::{BIN_VAR, SOCKET_VAR, frames};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Invocation {
    name: String,
    args: Vec<String>,
    socket: PathBuf,
}

/// When this process was started through a command link, run the command and
/// return its exit code. Executables that may be linked as commands, the probe
/// and any embedding it, call this first in `main`.
pub fn run_if_invoked() -> Option<i32> {
    let mut args = std::env::args_os();
    let invocation = detect(args.next()?, args)?;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build();
    let code = match runtime {
        Ok(runtime) => runtime.block_on(run(invocation)),
        Err(error) => {
            eprintln!("{}: {error}", invocation.name);
            1
        }
    };
    Some(code)
}

/// A process is a command when its name is a link in the command directory
/// its probe set; the executable otherwise runs normally.
fn detect(argv0: OsString, args: impl Iterator<Item = OsString>) -> Option<Invocation> {
    let name = Path::new(&argv0).file_name()?.to_str()?.to_owned();
    let bin = PathBuf::from(std::env::var_os(BIN_VAR)?);
    let link = std::fs::symlink_metadata(bin.join(&name)).ok()?;
    if !link.file_type().is_symlink() {
        return None;
    }
    let socket = PathBuf::from(std::env::var_os(SOCKET_VAR)?);
    let args = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
    Some(Invocation { name, args, socket })
}

async fn run(invocation: Invocation) -> i32 {
    let name = invocation.name.clone();
    match exchange(invocation).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{name}: {error}");
            1
        }
    }
}

async fn exchange(invocation: Invocation) -> io::Result<i32> {
    let stream = tokio::net::UnixStream::connect(&invocation.socket)
        .await
        .map_err(|error| {
            io::Error::new(error.kind(), format!("cannot reach the probe: {error}"))
        })?;
    let (mut reader, mut writer) = stream.into_split();
    let request = frames::Request {
        name: invocation.name,
        args: invocation.args,
        cwd: std::env::current_dir().unwrap_or_default(),
    };
    frames::write_json(&mut writer, frames::REQUEST, &request).await?;

    let mut stdout = tokio::io::stdout();
    let mut stderr = tokio::io::stderr();
    loop {
        let Some((kind, payload)) = frames::read_frame(&mut reader).await? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the probe closed the connection",
            ));
        };
        match kind {
            frames::READY => {
                let ready: frames::Ready = frames::parse_json(&payload)?;
                if ready.stdin {
                    send_input(&mut writer).await?;
                }
            }
            frames::STDOUT => {
                stdout.write_all(&payload).await?;
                stdout.flush().await?;
            }
            frames::STDERR => {
                stderr.write_all(&payload).await?;
                stderr.flush().await?;
            }
            frames::EXIT => {
                let exit: frames::Exit = frames::parse_json(&payload)?;
                return Ok(exit.code);
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected frame",
                ));
            }
        }
    }
}

/// Send all input. If the probe stops reading, its answer still follows.
async fn send_input(writer: &mut tokio::net::unix::OwnedWriteHalf) -> io::Result<()> {
    let mut input = tokio::io::stdin();
    let mut buffer = vec![0; frames::CHUNK];
    let sent = async {
        loop {
            let read = input.read(&mut buffer).await?;
            if read == 0 {
                return frames::write_frame(writer, frames::STDIN_END, &[]).await;
            }
            frames::write_frame(writer, frames::STDIN, &buffer[..read]).await?;
        }
    }
    .await;
    match sent {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}
