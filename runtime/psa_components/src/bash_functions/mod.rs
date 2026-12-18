//! Commands offered only in bash sessions. The command interface is
//! re-exported from `psa_agents`; commands also offered on other surfaces
//! live in `agent_functions` or `tools`.

mod psa_help;

pub(crate) use psa_help::format_listing;
pub use psa_help::{PSA_HELP, PsaHelp};

pub use psa_agents::bash_functions::*;

#[cfg(test)]
#[path = "../tests/bash_functions/tests.rs"]
mod tests;
