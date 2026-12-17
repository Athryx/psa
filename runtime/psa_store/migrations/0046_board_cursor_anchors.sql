-- no-transaction
-- A board read cursor is saved with the call that read it, which is now
-- either a tool result or a bash function call, so it references `events`
-- rather than `event_tool_result`. Rebuilt with foreign keys disabled, as in
-- 0045; idempotent, since the migration is only recorded after it commits.
PRAGMA foreign_keys = OFF;
BEGIN;

DROP TABLE IF EXISTS board_cursors_rebuild;
CREATE TABLE board_cursors_rebuild (
    event_pk INTEGER PRIMARY KEY REFERENCES events(event_pk),
    post_id INTEGER NOT NULL CHECK (post_id >= 0)
);
INSERT INTO board_cursors_rebuild (event_pk, post_id)
SELECT event_pk, post_id FROM board_cursors;
DROP TABLE board_cursors;
ALTER TABLE board_cursors_rebuild RENAME TO board_cursors;

COMMIT;
PRAGMA foreign_keys = ON;
