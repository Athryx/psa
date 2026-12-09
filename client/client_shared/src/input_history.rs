//! Recall of earlier composer inputs, as a shell does with Up and Down.
//!
//! Entries come from the agent's recorded messages and commands, so they
//! survive closed tabs and client restarts without being saved by the client.
//! Text cleared without being sent can be added, in memory only.
use crate::{ComposerInput, Frontend, RowId, Transcript, parse_composer_input};
use llm_api::api::ContentBlock;
use psa::api::{
    EventsPage,
    events::{EventType, MessageType},
};
use std::collections::BTreeMap;

/// Events to request per page when recall passes the loaded transcript. Most
/// events are agent output, so pages are larger than a transcript's.
pub const INPUT_HISTORY_PAGE: u32 = 1000;

/// What going back one entry needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecallStep {
    /// Show this text in the composer.
    Show(String),
    /// Fetch the agent's events before this cursor, then call
    /// [`InputHistory::apply_older_page`] or [`InputHistory::cancel_request`].
    LoadBefore(u64),
    /// Nothing older, or a page is already loading.
    Unchanged,
}

/// Where an entry stands, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    /// A recorded input, or with a nonzero number, text cleared after it (or
    /// before any input).
    Recorded(Option<RowId>, usize),
    /// Text cleared since the last submission, above every recorded input.
    Newest(usize),
}

impl Position {
    fn of_row(id: &RowId) -> Self {
        Self::Recorded(Some(id.clone()), 0)
    }
}

#[derive(Debug, Clone)]
struct Recalled {
    position: Position,
    text: String,
    /// The unsent text recall started from, restored after the newest entry.
    draft: String,
}

#[derive(Debug, Clone)]
struct OlderRequest {
    before: u64,
    /// The composer's text at the request; a later edit abandons the step.
    text: String,
}

/// Events paged in for recall, which the transcript does not hold.
#[derive(Debug, Clone)]
struct OlderPages {
    /// Where paging started.
    from: u64,
    /// Where the next page ends, or `None` at the beginning of history.
    next: Option<u64>,
    inputs: BTreeMap<RowId, String>,
}

/// One agent's input history and the position recall has reached in it.
#[derive(Debug, Clone)]
pub struct InputHistory {
    frontend: Frontend,
    older: Option<OlderPages>,
    /// Unsent text the user cleared, oldest first.
    cleared: Vec<(Position, String)>,
    recalled: Option<Recalled>,
    request: Option<OlderRequest>,
}

impl InputHistory {
    pub fn new(frontend: Frontend) -> Self {
        Self {
            frontend,
            older: None,
            cleared: Vec::new(),
            recalled: None,
            request: None,
        }
    }

    /// Whether `text` is the recalled entry, unedited. Clients keep the command
    /// menu closed for it, so Up and Down continue through history.
    pub fn is_recalled(&self, text: &str) -> bool {
        self.recalled
            .as_ref()
            .is_some_and(|recalled| recalled.text == text)
    }

    /// Start over from the newest entry at the next recall.
    pub fn end_recall(&mut self) {
        self.recalled = None;
        self.request = None;
    }

    /// Keep `text`, cleared from the composer unsent, as the newest entry.
    pub fn save_cleared(&mut self, text: String) {
        let known = self.is_recalled(&text);
        self.end_recall();
        if known || text.trim().is_empty() {
            return;
        }
        let position = Position::Newest(self.cleared.len() + 1);
        self.cleared.push((position, text));
    }

    /// The composer's text was submitted: its record will be newer than any
    /// text cleared so far.
    pub fn finish_submission(&mut self, transcript: &Transcript) {
        self.end_recall();
        // A provisional ID would sort after the submission's committed one.
        let latest = transcript
            .user_input_ids()
            .iter()
            .rfind(|id| matches!(id, RowId::Committed(_)));
        for (position, _) in &mut self.cleared {
            if let Position::Newest(number) = *position {
                *position = Position::Recorded(latest.cloned(), number);
            }
        }
    }

    /// Go back one entry from the composer's `current` text.
    pub fn recall_previous(&mut self, transcript: &Transcript, current: &str) -> RecallStep {
        if self.request.is_some() {
            return RecallStep::Unchanged;
        }
        self.discard_detached_pages(transcript);
        if !self.is_recalled(current) {
            self.recalled = None;
        }

        let position = self.recalled.as_ref().map(|recalled| &recalled.position);
        if let Some((position, text)) = self.find_previous(transcript, position, current) {
            let draft = match self.recalled.take() {
                Some(recalled) => recalled.draft,
                None => current.to_owned(),
            };
            self.recalled = Some(Recalled {
                position,
                text: text.clone(),
                draft,
            });
            return RecallStep::Show(text);
        }

        let Some(before) = self.older_cursor(transcript) else {
            return RecallStep::Unchanged;
        };
        self.request = Some(OlderRequest {
            before,
            text: current.to_owned(),
        });
        RecallStep::LoadBefore(before)
    }

    /// Go forward one entry, ending with the draft recall started from. `None`
    /// when `current` is not a recalled entry.
    pub fn recall_next(&mut self, transcript: &Transcript, current: &str) -> Option<String> {
        if !self.is_recalled(current) {
            return None;
        }
        self.request = None;
        let mut recalled = self.recalled.take()?;
        let Some((position, text)) = self.find_next(transcript, &recalled.position, current) else {
            return Some(recalled.draft);
        };
        recalled.position = position;
        recalled.text = text.clone();
        self.recalled = Some(recalled);
        Some(text)
    }

    /// Add the page requested before `before` and retry the step that needed
    /// it, unless the composer's text changed meanwhile.
    pub fn apply_older_page(
        &mut self,
        before: u64,
        page: EventsPage,
        transcript: &Transcript,
        current: &str,
    ) -> RecallStep {
        let Some(request) = self.request.take_if(|request| request.before == before) else {
            return RecallStep::Unchanged;
        };
        let older = self.older.get_or_insert_with(|| OlderPages {
            from: before,
            next: None,
            inputs: BTreeMap::new(),
        });
        // A cursor that does not advance would request the same page forever.
        older.next = page
            .next_before
            .filter(|next| page.has_older && *next < before);
        for envelope in page.events {
            if let Some(text) = input_text(&envelope.event.kind, self.frontend) {
                let id = RowId::Committed(envelope.event.id.0);
                older.inputs.insert(id, text);
            }
        }

        if request.text != current {
            return RecallStep::Unchanged;
        }
        self.recall_previous(transcript, current)
    }

    /// Forget a failed request, so the next recall asks again.
    pub fn cancel_request(&mut self, before: u64) {
        self.request.take_if(|request| request.before == before);
    }

    /// A reloaded transcript can start after the point paging started from,
    /// leaving events between them that neither holds.
    fn discard_detached_pages(&mut self, transcript: &Transcript) {
        let start = transcript.next_before.filter(|_| transcript.has_older);
        self.older
            .take_if(|older| start.is_some_and(|start| start > older.from));
    }

    fn older_cursor(&self, transcript: &Transcript) -> Option<u64> {
        let start = transcript.next_before.filter(|_| transcript.has_older)?;
        match &self.older {
            Some(older) => older.next.map(|next| next.min(start)),
            None => Some(start),
        }
    }

    /// Paged inputs older than everything the transcript lists.
    fn paged_inputs<'a>(
        &'a self,
        transcript: &'a Transcript,
    ) -> impl DoubleEndedIterator<Item = (&'a RowId, &'a String)> {
        let first_loaded = transcript.user_input_ids().first();
        self.older
            .iter()
            .flat_map(|older| older.inputs.iter())
            .filter(move |(id, _)| first_loaded.is_none_or(|first| *id < first))
    }

    /// The nearest entry before `position` (or the newest) that differs from
    /// `current`, so repeated inputs take one step.
    fn find_previous(
        &self,
        transcript: &Transcript,
        position: Option<&Position>,
        current: &str,
    ) -> Option<(Position, String)> {
        let is_before = |entry: &Position| position.is_none_or(|position| entry < position);
        let loaded = transcript
            .user_input_ids()
            .iter()
            .rev()
            .filter(|id| is_before(&Position::of_row(id)))
            .filter_map(|id| Some((Position::of_row(id), self.loaded_text(transcript, id)?)));
        let paged = self
            .paged_inputs(transcript)
            .rev()
            .map(|(id, text)| (Position::of_row(id), text.clone()))
            .filter(|(entry, _)| is_before(entry));
        let recorded = loaded.chain(paged).find(|(_, text)| text != current);
        let cleared = self
            .cleared
            .iter()
            .rfind(|(entry, text)| is_before(entry) && text != current)
            .cloned();
        // `None` sorts first, so this is the later of the entries found.
        recorded.max(cleared)
    }

    fn find_next(
        &self,
        transcript: &Transcript,
        position: &Position,
        current: &str,
    ) -> Option<(Position, String)> {
        let paged = self
            .paged_inputs(transcript)
            .map(|(id, text)| (Position::of_row(id), text.clone()))
            .filter(|(entry, _)| entry > position);
        let loaded = transcript
            .user_input_ids()
            .iter()
            .filter(|id| Position::of_row(id) > *position)
            .filter_map(|id| Some((Position::of_row(id), self.loaded_text(transcript, id)?)));
        let recorded = paged.chain(loaded).find(|(_, text)| text != current);
        let cleared = self
            .cleared
            .iter()
            .find(|(entry, text)| entry > position && text != current)
            .cloned();
        recorded.into_iter().chain(cleared).min()
    }

    fn loaded_text(&self, transcript: &Transcript, id: &RowId) -> Option<String> {
        input_text(transcript.row_payload(id)?.kind(), self.frontend)
    }
}

/// What to type to repeat a recorded message or command; `None` for other
/// events and messages without text.
fn input_text(kind: &EventType, frontend: Frontend) -> Option<String> {
    let message = match kind {
        EventType::Command(command) => return Some(command.command_line()),
        EventType::Message(message) if message.message_type == MessageType::Human => message,
        _ => return None,
    };
    let blocks: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect();
    let text = blocks.join("\n");
    if text.trim().is_empty() {
        return None;
    }

    // Text sent with a doubled slash was recorded without it.
    match parse_composer_input(&text, frontend) {
        ComposerInput::Text(sent) if sent == text => Some(text),
        _ => Some(format!("/{text}")),
    }
}

#[cfg(test)]
#[path = "tests/input_history/tests.rs"]
mod tests;
