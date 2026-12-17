//! Shared rules for `FunctionCall` events recorded from CodeMode and bash commands.

use crate::prompts::truncate_middle;

/// Bytes of each recorded output or error text; longer text keeps its ends.
pub const MAX_RECORDED_TEXT: usize = 16 * 1024;

/// Text as stored in a `FunctionCall` event.
pub fn recorded_text(text: &str) -> String {
    truncate_middle(text, MAX_RECORDED_TEXT).into_owned()
}
