-- no-transaction
-- A delivered agent message is recorded as its own event, so a message sent by
-- a CodeMode or bash function links to that function call rather than only to
-- a tool result. Rebuilds `events` to widen the kind CHECK, as 0045 did, with
-- foreign keys disabled; idempotent, since the migration is only recorded after
-- this script commits.
PRAGMA foreign_keys = OFF;
BEGIN;

DROP TABLE IF EXISTS events_message_delivered_rebuild;
CREATE TABLE events_message_delivered_rebuild (
    event_pk INTEGER PRIMARY KEY,
    agent_id INTEGER NOT NULL REFERENCES agents(id),
    event_seq INTEGER NOT NULL CHECK (event_seq >= 1),
    session_position INTEGER NOT NULL CHECK (session_position >= 1),
    timestamp_us INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('status_change', 'model', 'new_context', 'message', 'thinking', 'provider_item', 'tool_definition', 'tool_call', 'tool_result', 'compaction', 'log', 'result', 'inference_start', 'inference_end', 'command', 'decision_call', 'function_call', 'message_delivered')),
    UNIQUE (agent_id, event_seq),
    UNIQUE (event_pk, kind)
);
INSERT INTO events_message_delivered_rebuild (event_pk, agent_id, event_seq, session_position, timestamp_us, kind)
SELECT event_pk, agent_id, event_seq, session_position, timestamp_us, kind FROM events;
DROP TABLE events;
ALTER TABLE events_message_delivered_rebuild RENAME TO events;
CREATE INDEX events_position ON events(agent_id, session_position);
CREATE INDEX events_result_sequence ON events(agent_id, event_seq) WHERE kind = 'result';
CREATE INDEX events_agent_kind_sequence ON events(agent_id, kind, event_seq);

CREATE TABLE IF NOT EXISTS event_message_delivered (
    event_pk INTEGER PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'message_delivered' CHECK (kind = 'message_delivered'),
    value TEXT NOT NULL CHECK (json_valid(value)),
    FOREIGN KEY (event_pk,kind) REFERENCES events(event_pk,kind)
);

COMMIT;
PRAGMA foreign_keys = ON;
