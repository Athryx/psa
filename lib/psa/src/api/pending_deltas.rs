//! Incremental updates to provisional events.
//!
//! Streaming model output grows a provisional event a few tokens at a time.
//! Rather than resending the whole event, the server describes each revision
//! as appends to the previous one: text appended to a string, or items
//! appended to an array, located by a path into the event's JSON form. Any
//! other change is published as a full [`StreamMessage::Upsert`](super::StreamMessage::Upsert).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{AgentId, PendingEvent, PendingEventId, SessionId};

/// Appends that turn revision `base_revision` of a provisional event into `revision`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingDelta {
    /// Identifier of the provisional item.
    pub id: PendingEventId,
    /// Session containing the provisional item.
    pub session_id: SessionId,
    /// Agent publishing the provisional item.
    pub agent_id: AgentId,
    /// Revision these appends apply to.
    pub base_revision: u64,
    /// Revision after applying these appends.
    pub revision: u64,
    /// Appends to the event payload's JSON form, applied in order.
    pub ops: Vec<PendingDeltaOp>,
}

/// One step into a JSON value: an object key or an array index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonPathSegment {
    /// Array element index.
    Index(usize),
    /// Object member key.
    Key(String),
}

/// An append to one location inside a provisional event payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum PendingDeltaOp {
    /// Appends text to the string at `path`.
    AppendText {
        /// Location of the string.
        path: Vec<JsonPathSegment>,
        /// Text to append.
        text: String,
    },
    /// Appends items to the array at `path`.
    AppendItems {
        /// Location of the array.
        path: Vec<JsonPathSegment>,
        /// Items to append.
        items: Vec<Value>,
    },
}

/// Why a [`PendingDelta`] could not be applied.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PendingDeltaError {
    /// The delta names another provisional item.
    #[error("delta is for another provisional item")]
    WrongItem,
    /// The delta starts from a different revision than the local item.
    #[error("delta applies to revision {expected}, local item is at revision {actual}")]
    RevisionMismatch {
        /// Revision the delta applies to.
        expected: u64,
        /// Revision of the local item.
        actual: u64,
    },
    /// An op's path or target type does not match the payload.
    #[error("delta does not match the provisional payload: {0}")]
    InvalidOp(String),
}

impl PendingDelta {
    /// Describes `next` as appends to `previous`, or returns `None` when the
    /// change is not append-only and a full upsert is needed. An unchanged
    /// payload yields a delta with no ops.
    pub fn between(previous: &PendingEvent, next: &PendingEvent) -> Option<Self> {
        if previous.id != next.id
            || previous.session_id != next.session_id
            || previous.agent_id != next.agent_id
        {
            return None;
        }

        let old = serde_json::to_value(&previous.kind).ok()?;
        let new = serde_json::to_value(&next.kind).ok()?;
        let mut ops = Vec::new();
        let mut path = Vec::new();
        if !diff_appends(&old, &new, &mut path, &mut ops) {
            return None;
        }

        Some(Self {
            id: next.id.clone(),
            session_id: next.session_id,
            agent_id: next.agent_id,
            base_revision: previous.revision,
            revision: next.revision,
            ops,
        })
    }

    /// Whether `self` continues directly from `previous` for the same item.
    pub fn follows(&self, previous: &PendingDelta) -> bool {
        self.id == previous.id
            && self.session_id == previous.session_id
            && self.agent_id == previous.agent_id
            && self.base_revision == previous.revision
    }

    /// Appends the ops of a delta that [`follows`](Self::follows) this one,
    /// producing one delta spanning both revisions.
    pub fn merge_following(&mut self, next: PendingDelta) {
        self.revision = next.revision;
        for op in next.ops {
            match (self.ops.last_mut(), op) {
                (
                    Some(PendingDeltaOp::AppendText { path, text }),
                    PendingDeltaOp::AppendText {
                        path: next_path,
                        text: next_text,
                    },
                ) if *path == next_path => text.push_str(&next_text),
                (_, op) => self.ops.push(op),
            }
        }
    }
}

impl PendingEvent {
    /// Applies `delta` in place. On error the event is unchanged.
    pub fn apply_delta(&mut self, delta: &PendingDelta) -> Result<(), PendingDeltaError> {
        if delta.id != self.id
            || delta.session_id != self.session_id
            || delta.agent_id != self.agent_id
        {
            return Err(PendingDeltaError::WrongItem);
        }
        if delta.base_revision != self.revision {
            return Err(PendingDeltaError::RevisionMismatch {
                expected: delta.base_revision,
                actual: self.revision,
            });
        }

        if !delta.ops.is_empty() {
            let mut value = serde_json::to_value(&self.kind)
                .map_err(|error| PendingDeltaError::InvalidOp(error.to_string()))?;
            for op in &delta.ops {
                apply_op(&mut value, op)?;
            }
            self.kind = serde_json::from_value(value)
                .map_err(|error| PendingDeltaError::InvalidOp(error.to_string()))?;
        }
        self.revision = delta.revision;
        Ok(())
    }
}

/// Records the appends turning `old` into `new`, returning false when another
/// kind of change is needed.
fn diff_appends(
    old: &Value,
    new: &Value,
    path: &mut Vec<JsonPathSegment>,
    ops: &mut Vec<PendingDeltaOp>,
) -> bool {
    match (old, new) {
        (Value::String(old), Value::String(new)) => {
            let Some(text) = new.strip_prefix(old.as_str()) else {
                return false;
            };
            if !text.is_empty() {
                ops.push(PendingDeltaOp::AppendText {
                    path: path.clone(),
                    text: text.to_owned(),
                });
            }
            true
        }
        (Value::Array(old), Value::Array(new)) => {
            if new.len() < old.len() {
                return false;
            }
            for (index, (old, new)) in old.iter().zip(new).enumerate() {
                path.push(JsonPathSegment::Index(index));
                let appended = diff_appends(old, new, path, ops);
                path.pop();
                if !appended {
                    return false;
                }
            }
            if new.len() > old.len() {
                ops.push(PendingDeltaOp::AppendItems {
                    path: path.clone(),
                    items: new[old.len()..].to_vec(),
                });
            }
            true
        }
        (Value::Object(old), Value::Object(new)) => {
            if old.len() != new.len() {
                return false;
            }
            for (key, old) in old {
                let Some(new) = new.get(key) else {
                    return false;
                };
                path.push(JsonPathSegment::Key(key.clone()));
                let appended = diff_appends(old, new, path, ops);
                path.pop();
                if !appended {
                    return false;
                }
            }
            true
        }
        _ => old == new,
    }
}

fn apply_op(value: &mut Value, op: &PendingDeltaOp) -> Result<(), PendingDeltaError> {
    match op {
        PendingDeltaOp::AppendText { path, text } => match resolve_path(value, path)? {
            Value::String(target) => target.push_str(text),
            _ => return Err(PendingDeltaError::InvalidOp("expected a string".into())),
        },
        PendingDeltaOp::AppendItems { path, items } => match resolve_path(value, path)? {
            Value::Array(target) => target.extend(items.iter().cloned()),
            _ => return Err(PendingDeltaError::InvalidOp("expected an array".into())),
        },
    }
    Ok(())
}

fn resolve_path<'a>(
    mut value: &'a mut Value,
    path: &[JsonPathSegment],
) -> Result<&'a mut Value, PendingDeltaError> {
    for segment in path {
        let next = match (value, segment) {
            (Value::Object(map), JsonPathSegment::Key(key)) => map.get_mut(key),
            (Value::Array(items), JsonPathSegment::Index(index)) => items.get_mut(*index),
            _ => None,
        };
        value = next.ok_or_else(|| PendingDeltaError::InvalidOp(format!("no {segment:?}")))?;
    }
    Ok(value)
}

#[cfg(test)]
#[path = "../tests/api/pending_deltas/tests.rs"]
mod tests;
