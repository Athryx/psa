-- Tool definitions may name the FileTools bundle's ls, grep, and find tools.
CREATE TABLE event_tool_definition_search (
    event_pk INTEGER PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'tool_definition' CHECK (kind = 'tool_definition'),
    tool_id TEXT NOT NULL CHECK (tool_id IN (
        'read', 'edit', 'write', 'bash', 'interact_bash', 'close_bash',
        'set_goal', 'set_goal_status', 'create_agent', 'send_message', 'wait_message', 'list_agents',
        'ask_question', 'record_result', 'codemode', 'reset_codemode',
        'export_trace', 'list_sessions', 'web_search', 'web_extract', 'post_message',
        'ls', 'grep', 'find'
    )),
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    parameters TEXT NOT NULL CHECK (json_valid(parameters)),
    strict INTEGER CHECK (strict IN (0,1)),
    FOREIGN KEY (event_pk,kind) REFERENCES events(event_pk,kind)
);
INSERT INTO event_tool_definition_search (event_pk, kind, tool_id, name, description, parameters, strict)
SELECT event_pk, kind, tool_id, name, description, parameters, strict FROM event_tool_definition;
DROP TABLE event_tool_definition;
ALTER TABLE event_tool_definition_search RENAME TO event_tool_definition;
