-- A session's message board. Posts are numbered per session; forks copy the
-- posts made up to their fork position, keeping their numbers.
CREATE TABLE board_posts (
    session_id INTEGER NOT NULL REFERENCES sessions(id),
    post_id INTEGER NOT NULL CHECK (post_id >= 1),
    -- Last session position when the post was made; bounds fork copies.
    position INTEGER NOT NULL,
    sender_id INTEGER NOT NULL REFERENCES agents(id),
    sender_name TEXT NOT NULL,
    everyone INTEGER NOT NULL CHECK (everyone IN (0,1)),
    mentions TEXT NOT NULL CHECK (json_valid(mentions)),
    content TEXT NOT NULL,
    created_at_us INTEGER NOT NULL,
    PRIMARY KEY (session_id, post_id)
);

-- Internal state only: the newest board post an agent read as new, attached
-- to the tool result that read it. Never part of event payloads.
CREATE TABLE board_cursors (
    event_pk INTEGER PRIMARY KEY REFERENCES event_tool_result(event_pk),
    post_id INTEGER NOT NULL CHECK (post_id >= 0)
);

-- Tool definitions may name the MessageBoard bundle's post_message tool.
CREATE TABLE event_tool_definition_board (
    event_pk INTEGER PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'tool_definition' CHECK (kind = 'tool_definition'),
    tool_id TEXT NOT NULL CHECK (tool_id IN (
        'read', 'edit', 'write', 'bash', 'interact_bash', 'close_bash',
        'set_goal', 'set_goal_status', 'create_agent', 'send_message', 'wait_message', 'list_agents',
        'ask_question', 'record_result', 'codemode', 'reset_codemode',
        'export_trace', 'list_sessions', 'web_search', 'web_extract', 'post_message'
    )),
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    parameters TEXT NOT NULL CHECK (json_valid(parameters)),
    strict INTEGER CHECK (strict IN (0,1)),
    FOREIGN KEY (event_pk,kind) REFERENCES events(event_pk,kind)
);
INSERT INTO event_tool_definition_board (event_pk, kind, tool_id, name, description, parameters, strict)
SELECT event_pk, kind, tool_id, name, description, parameters, strict FROM event_tool_definition;
DROP TABLE event_tool_definition;
ALTER TABLE event_tool_definition_board RENAME TO event_tool_definition;
