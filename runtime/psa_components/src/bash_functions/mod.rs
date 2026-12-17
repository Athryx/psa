//! Concrete commands callable from bash sessions. The command interface is
//! re-exported from `psa_agents`. Each command parses its arguments and
//! formats its output; the behaviour it shares with CodeMode functions lives
//! in the owning bundle's module.

mod board_messages;
mod decide;
mod list_decision_models;
mod new_board_messages;
mod post_message;
mod psa_help;

pub use board_messages::{BOARD_MESSAGES, BoardMessages};
pub use decide::{DECIDE, Decide};
pub use list_decision_models::{LIST_DECISION_MODELS, ListDecisionModels};
pub use new_board_messages::{NEW_BOARD_MESSAGES, NewBoardMessages};
pub use post_message::{POST_MESSAGE, PostMessage};
pub(crate) use psa_help::format_listing;
pub use psa_help::{PSA_HELP, PsaHelp};

pub use psa_agents::bash_functions::*;

#[cfg(test)]
#[path = "../tests/bash_functions/tests.rs"]
mod tests;
