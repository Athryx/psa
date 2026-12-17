//! Framing between a command shim and the probe on the local socket.
//!
//! Each frame is a kind byte, a big-endian `u32` length, and the payload. The
//! shim sends a request, the probe answers ready (or with an error and exit),
//! the shim sends any input, and the probe streams output and then the exit code.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{io, path::PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Shim to probe: [`Request`].
pub const REQUEST: u8 = 0;
/// Shim to probe: a chunk of input.
pub const STDIN: u8 = 1;
/// Shim to probe: the end of input.
pub const STDIN_END: u8 = 2;
/// Probe to shim: [`Ready`].
pub const READY: u8 = 3;
/// Probe to shim: a chunk of standard output.
pub const STDOUT: u8 = 4;
/// Probe to shim: a chunk of standard error.
pub const STDERR: u8 = 5;
/// Probe to shim: [`Exit`]; the last frame.
pub const EXIT: u8 = 6;

/// Largest payload; the request carries every argument.
const MAX_FRAME: usize = 8 * 1024 * 1024;
/// Input chunk size, matching the probe protocol's data frames.
pub const CHUNK: usize = 64 * 1024;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub name: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Ready {
    /// Whether the shim should send its input.
    pub stdin: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Exit {
    pub code: i32,
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    payload: &[u8],
) -> io::Result<()> {
    let length = u32::try_from(payload.len())
        .ok()
        .filter(|length| *length as usize <= MAX_FRAME)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    let mut header = [0u8; 5];
    header[0] = kind;
    header[1..].copy_from_slice(&length.to_be_bytes());
    writer.write_all(&header).await?;
    writer.write_all(payload).await?;
    writer.flush().await
}

pub async fn write_json(
    writer: &mut (impl AsyncWrite + Unpin),
    kind: u8,
    value: &impl Serialize,
) -> io::Result<()> {
    let payload = serde_json::to_vec(value).map_err(io::Error::other)?;
    write_frame(writer, kind, &payload).await
}

/// The next frame, or `None` when the peer closed between frames.
pub async fn read_frame(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    if length > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload).await?;
    Ok(Some((header[0], payload)))
}

pub fn parse_json<T: DeserializeOwned>(payload: &[u8]) -> io::Result<T> {
    serde_json::from_slice(payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}
