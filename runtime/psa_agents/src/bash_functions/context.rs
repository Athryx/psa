//! Where a bash function was called from.

use std::path::PathBuf;

/// The bash session and directory a command ran in. Bash functions get the
/// same `AgentContext` as tools; this is the part only they have.
#[derive(Debug, Clone)]
pub struct BashCall {
    /// Name of the bash session the command ran in.
    pub bash_session: String,
    /// Working directory of the calling process, on the probe.
    pub working_directory: PathBuf,
}
