//! Shared rules for `FunctionCall` events recorded from CodeMode and bash commands.

use crate::prompts::truncate_middle;

/// Bytes of each recorded output or error text; longer text keeps its ends.
pub const MAX_RECORDED_TEXT: usize = 16 * 1024;

/// A new ID for a `FunctionCall` event, unique across agents.
pub fn new_function_call_id() -> String {
    format!("fc_{}", psa::api::probes::Uuid::new_v4().simple())
}

/// Text as stored in a `FunctionCall` event.
pub fn recorded_text(text: &str) -> String {
    truncate_middle(text, MAX_RECORDED_TEXT).into_owned()
}
