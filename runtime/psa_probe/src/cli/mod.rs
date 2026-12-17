//! Agent commands for processes the probe spawns.
//!
//! A spawn with a [`CliScope`](psa::api::probes::CliScope) gets a directory of
//! links to the probe executable, first on its `PATH`. Run under a link's name,
//! the executable acts as a shim ([`shim::run_if_invoked`]): it sends its
//! arguments to the probe's local socket, the probe checks which spawned
//! process tree the caller belongs to from the socket's peer credentials, and
//! forwards the invocation to the server.

mod frames;
mod listener;
mod scopes;
pub mod shim;

use psa::api::probes::CliScope;
use psa_shared::probe_transport::Connection;
use scopes::{RootGuard, ScopeDirectory, Scopes};
use std::{
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::watch;

/// Variable naming the probe's command socket in scoped processes.
pub const SOCKET_VAR: &str = "PSA_CLI_SOCKET";
/// Variable naming a scoped process's command directory.
pub const BIN_VAR: &str = "PSA_CLI_BIN";

/// The probe's command socket and the scopes of the processes it spawned.
pub(crate) struct Cli {
    /// Parent of every scope's command directory.
    directories: PathBuf,
    socket: PathBuf,
    /// Executable linked as every command.
    executable: PathBuf,
    scopes: Arc<Scopes>,
    connection: watch::Sender<Option<Connection>>,
}

impl Cli {
    pub fn new(data_dir: &Path, executable: PathBuf) -> Self {
        Self {
            directories: data_dir.join("cli"),
            socket: data_dir.join("run").join("cli.sock"),
            executable,
            scopes: Arc::default(),
            connection: watch::channel(None).0,
        }
    }

    /// Bind the command socket and serve it until the returned task is aborted.
    /// Directories left by an earlier run are removed first.
    pub async fn start(self: &Arc<Self>) -> io::Result<tokio::task::JoinHandle<()>> {
        let _ = tokio::fs::remove_dir_all(&self.directories).await;
        tokio::fs::create_dir_all(&self.directories).await?;

        let run = self.socket.parent().expect("socket has a parent");
        tokio::fs::create_dir_all(run).await?;
        tokio::fs::set_permissions(run, std::fs::Permissions::from_mode(0o700)).await?;
        match tokio::fs::remove_file(&self.socket).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = tokio::net::UnixListener::bind(&self.socket)?;
        Ok(tokio::spawn(listener::serve(Arc::clone(self), listener)))
    }

    /// Record the live server connection, or its loss.
    pub fn set_connection(&self, connection: Option<Connection>) {
        self.connection.send_replace(connection);
    }

    fn connection(&self) -> Option<Connection> {
        self.connection
            .borrow()
            .clone()
            .filter(|connection| !connection.is_closed())
    }

    /// Create `scope`'s command directory and the environment that exposes it.
    pub async fn prepare(&self, scope: CliScope) -> io::Result<PreparedScope> {
        let directory = ScopeDirectory::create(&self.directories, &self.executable, &scope).await?;
        Ok(PreparedScope {
            scope,
            directory,
            socket: self.socket.clone(),
        })
    }

    /// Accept invocations from `root`'s process tree until the guard drops.
    pub fn register(&self, root: u32, prepared: &PreparedScope) -> RootGuard {
        self.scopes.insert(root, prepared.scope.clone())
    }
}

/// A scope whose command directory exists, before its process is spawned.
pub(crate) struct PreparedScope {
    scope: CliScope,
    directory: ScopeDirectory,
    socket: PathBuf,
}

impl PreparedScope {
    /// Directory to put first on the process's `PATH`.
    pub fn bin(&self) -> &Path {
        &self.directory.bin
    }

    /// Variables the process needs for its commands to reach the probe.
    pub fn environment(&self) -> [(&'static str, &Path); 2] {
        [(SOCKET_VAR, &self.socket), (BIN_VAR, &self.directory.bin)]
    }

    pub async fn remove(self) {
        self.directory.remove().await;
    }
}
