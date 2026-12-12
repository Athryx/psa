# Required Features

Http endpoints, with server side events streaming to client. streams in agent events and partial completed events.

## Client authentication

All client HTTP/SSE endpoints, including `GET /health`, require
`Authorization: Bearer <client_key>` using `[psa].client_key` from the server's
`auth.toml`. Missing or invalid credentials return HTTP 401. The separate
`GET /probes/connect` route uses `[psa].probe_key`, not the client key. Keys grant
their respective trusted access; there is no per-user authorization.

Construct the async Rust client with `Client::new(base_url, client_key)`, or
`Client::with_http_client(base_url, client_key, http)` for a custom reqwest
transport. Both constructors require the client key; all requests, including SSE,
send it as a bearer token, overriding any default Authorization header on the
transport. Use TLS or a trusted encrypted tunnel for remote connections.

## Client-safe configuration

Authenticated `GET /config` returns `{"default_agent_name":"root"}` (or the
server-configured name). `Client::get_config()` fetches this suggestion; it does
not guarantee a matching agent configuration exists.

`POST /config/reload` (`Client::reload_config()`) re-reads the server's
`config.toml` and `auth.toml` and returns a `ReloadedConfig`. Its
`restart_required` lists changed settings that only apply after a restart, such
as `server.listen`. An invalid file is rejected with `invalid_input` and changes
nothing.

## Session and Agent

/sessions/{id}
- create session
- fork session
- resume every interrupted agent (`POST .../resume`, `Client::resume_session`):
  each gets a short harness message telling it to continue; returns the
  resumed agent IDs in `ResumedAgents`
- update session
- view session
- list sessions

/sessions/{id}/events
- query events in a range
  - optional flag to include non persisted events
  - `Accept: text/event-stream` for SSE; `Accept: application/json` for JSON

/sessions/{id}/board
- list message board posts (`GET .../board?after=0&limit=200`,
  `Client::list_board_posts`): `Vec<BoardPost>` oldest first, with IDs greater
  than `after`; `limit` is 1 to 1000 and defaults to 200. Agents with the
  MessageBoard bundle post here; forks copy posts made up to their fork point
  and keep their numbers.
- new posts are published live as `StreamMessage::BoardPosted { post }` on the
  session's event streams (whole-session and per-agent; not results-only
  streams). They are not replayed, so load the board after subscribing and
  merge by post ID.

/sessions/{id}/agents/{id}
- create agent
- list agents
- get agents
- list the components it has installed (`GET .../components`,
  `Client::get_agent_components`): each bundle in definition order with the
  tools, hooks (by `HookStage`), and CodeMode functions it installed for this
  agent. The server installs an agent that has not yet run to describe it,
  exactly as its first worker would.
- submit requests to interrupt, send a message, or record a finished client-side
  slash command (`AgentRequest::RecordCommand`)
- run a typed command (`POST .../commands`, `Client::send_command`); the response
  is its `CommandResult` once it finishes. See `docs/COMPACTION.md#commands`;
  `AgentCommand::Goal` is described in `docs/GOALS_AND_SUBAGENTS.md#goal-commands`
  and `AgentCommand::Reprompt` in `docs/REPROMPT.md`.

`GET /sessions/{session_id}/agents/{agent_id}/context-state` returns an
`AgentContextState` with the effective model configuration, the last inference's
reported total tokens (or the sum when both input and output are reported), and
an inclusive agent event `head`. Token usage is neither cumulative spend nor an
exact current context size; it is unknown after a reset or compaction. A failed or
cancelled inference, or one without reported tokens, keeps the previous value. To reconcile with an already subscribed
stream, apply committed agent events newer than `head` in agent event order;
ignore older replay. The model catalog provides the optional model context limit.

/sessions/{id}/agents/{id}/events
- query events in a range
  - optional flag to include non persisted events
  - `Accept: text/event-stream` for SSE; `Accept: application/json` for JSON

## Ordered session summaries and the global feed

### Projects

Sessions carry an optional `project_id: Option<ProjectId>`. `None` is a global
session, which is what interactive clients create; API-driven applications set a
project (typically the name of their `ConfigGroup::Custom` namespace) in
`CreateSession.project_id`. The project is fixed for the session's lifetime and
forks inherit it. Project IDs must be nonblank, without surrounding whitespace,
and at most `ProjectId::MAX_LEN` (1024) bytes. `GET /projects` /
`Client::list_projects()` returns the sorted distinct projects of existing
sessions; global sessions are not represented there.

### Session pages

`POST /sessions/query` / `Client::list_sessions(&SessionsQuery)` return
`SessionsPage { sessions, next_before, revision }`. Set `flat=true` to include
forks; otherwise `parent` selects children or its absence selects roots.
`flat=true` and `parent` together are invalid. `filter: SessionFilter` narrows
the page, with criteria combined by AND:

- `name_contains`: substring of the name, ignoring ASCII case; empty matches all.
- `probe_ids`: any of these probes; empty matches all.
- `project_ids`: any of these projects, where `null` selects global sessions;
  empty matches all.

`SessionFilter::matches(&Session)` applies exactly the server's semantics, so
clients use it to decide which live feed updates belong in a filtered list.
Summaries include published busy state, ordered by `updated_at DESC, id DESC`.
`limit` defaults to 100 (1–1000); pass opaque `next_before` as `before`.
Cursors are exclusive and bound to the query scope (`flat`, `parent`, and
`filter`), not to page size. Keyset pages are not an immutable snapshot: merge
by session ID and reconcile the feed.

`GET /events?kind=session_updated` /
`Client::stream_global_events(&GlobalEventsQuery, last_event_id)` are a separate
SSE-only summary feed. It carries every session, unfiltered, so a client sees a
session leave its filter (for example after a rename) as well as enter it. The typed allowlist currently contains only
`GlobalEventKind::SessionUpdated`; no transcript data is exposed. Messages:

- `ready { revision }`: subscription established.
- `session_updated { revision, session }`: full committed summary upsert.
- `resync_required`: discard the bootstrap and start a fresh subscription/reload.

Subscribe first, wait for ready, buffer updates while fetching pages, and apply
updates newer than each page's `revision`. Keep per-session revisions so a late
page cannot overwrite newer state. Revisions are global monotonic publication
order within one server lifetime, not timestamps: busy transitions do not change
`updated_at`. Creation, metadata/model edits, agent creation, event commits, and
busy transitions publish summaries under the same gate. Token/provisional
updates do not publish summaries. Both server and client buffering must be
bounded; the server closes with resync on overflow. EOF/reconnect also requires
fresh bootstrap; supplying Last-Event-ID explicitly returns resync, not replay.
There is no durable replay or deletion operation. Refresh probe/model catalogs
separately.

## Recent and backward transcript history

Both event scopes accept JSON-only `recent=true` for the latest bounded page or
exclusive `before=N` for an older page. Events remain chronological.
`EventsPage.next_before` and `has_older` identify older history; `head` is the
captured live cursor. Agent cursors are event IDs, session cursors are session
positions (including gaps from agent creation). `limit` remains 1–10000.

Connect the existing forward SSE with `after=page.head` and no upper bound;
commits between page capture and SSE connection are replayed, then snapshot
replaces pending events/questions. Recent JSON pages may include current pending
state; older `before` pages always return empty pending/questions and must not
replace current live state. Merge committed events by scoped identity.
`recent` and `before` are mutually exclusive, incompatible with nonzero
`after` or `through`, and rejected on SSE. Existing forward pagination,
Last-Event-ID replay, finite through streams, and provisional promotion remain
unchanged. Empty history still has a usable head cursor.

Transcript `Message` events may include an optional `description` display label,
used for system instructions. It is omitted when absent; older events without it
remain readable. The label is not included in model-facing message content.

## Agent configurations and immutable snapshots

Named configurations are mutable; agent creation resolves and pins an immutable
executable snapshot. A `ConfigId` contains `config_group` and `name`, not a
snapshot ID. The current routes and async client methods are:

- `POST /agent-configs` / `upsert_agent_configs(&configs)` atomically creates or
  replaces a JSON array of `AgentConfigInput` values and returns HTTP 200 with
  `Vec<AgentConfigStatus>`. Omitted/null bundles inherit the server
  defaults; an explicit list replaces them, even when empty. Passing
  normalized `AgentConfig` values through the client makes all lists explicit.
- `GET /agent-configs` / `list_agent_configs()` returns all registered
  configurations and dependency statuses without rescanning. `GET /skills` /
  `list_skills()` does the same for skills.
- `POST /configs/refresh` / `refresh_configs(&session_ids)` rescans the server's
  global configuration directory and each listed session's `.agents` directory
  (`ConfigGroup::AgentsDir`), discovering it on first use; HTTP 204 on success.
- `POST /configs/discover` / `discover_configs(probe_id, &directory)` finds
  the `.agents` directory a session in that directory would use, before the
  session exists, and rescans it with the global directory. It returns
  `DiscoveredConfigs { group, searched }`; `searched` is false when the probe
  is offline. The TUI uses it to offer a new session's configurations.
- `GET /agent-configs/lookup` / `get_agent_config(&config_id)` sends the
  `ConfigId` as `ConfigLookup` query parameters (`name`, `group`, and `custom`
  or `path` with `probe_id` as the group needs) and returns its current `AgentConfigStatus`, or HTTP 404 if unknown.
  A status contains the normalized `config` and `status.missing_components`.
- `GET /agent-snapshots/{definition_id}` /
  `get_resolved_agent_config(definition_id)` returns a `ResolvedAgentConfig`,
  or HTTP 404 for an unknown ID. It contains
  captured source `config`, executable `definition`, and resolved `references`
  for subagent snapshots and mutable skill records.

`POST /sessions/{session_id}/agents` accepts `CreateAgent` with a
`config_id`, instance `name`, and optional allowed `model` selection. It resolves
and pins the current configuration graph; subsequent configuration upserts do
not modify existing agents' snapshots. Legacy `/agent-definitions` CRUD is
removed, not retained as a compatibility API. See
[configuration schema and resolution](../docs/AGENT_DEF_SCHEMA.md) for input
fields, model policies, discovery, and snapshot semantics.

Definitions contain `name`, `description`, `selectable`, `bundles`, an
optional `model_config` override, `skills` paths, and `permitted_subagents` IDs.
Components use `Vec<BundleConfig>`, not identity enums. Tools and hooks are
installed only by bundles; there is no standalone tool or hook configuration,
and no `tools` or `hooks` field on configs, definitions, or defaults. `ToolId`
remains a runtime tool identity. `Compaction { reserve_tokens,
keep_recent_tokens, context_window }` runs before requests; omitted budgets
default to 16384/20000 and the optional context-window override defaults to the
model catalog. Generated server configs enable it. See
[compaction](../docs/COMPACTION.md), including hidden summarizer agents and
`Sessions::await_result`. For ordinary execution, configure
`{"Startup":{}}` and a completion bundle such as `"StopWithoutTools"`.

`Startup { base_prompt, project_context, cwd, skills }` (each flag defaults to
true; `base_prompt = false` omits DefaultStartup's base instructions) installs,
in order, the `DefaultStartup`, `ToolDefinitions`, and enabled `ProjectContext`,
`Cwd`, and `Skills` creation hooks, plus the `SessionModelUpdate` session-update
hook. Hooks run in bundle order, so list `Startup` first: its `NewContext`
clears context written at creation by any bundle listed before it.

`DefaultStartup` emits `NewContext`, the resolved `Model`, and (unless
`base_prompt` is false) a base assistant
identity `System` message for root agents, without tools. `ToolDefinitions`
separately emits instance tool-definition events. Both skip forks to preserve
inherited context. `Cwd` emits a `System` message containing
`<cwd>\nSESSION_CWD\n</cwd>` with the session working directory XML-escaped; it
does not skip forks.

The `ExtraSystemPrompt { prompt: String }` bundle emits its configured prompt
verbatim as a separate `System` message on creation, after Startup, unless
empty. It is opt-in with a payload, not an agent-level `extra_system_prompt`
field. JSON uses `{"ExtraSystemPrompt":{"prompt":"Follow the project conventions."}}`;
a TOML bundle entry is `{ ExtraSystemPrompt = { prompt = "Follow the project conventions." } }`.
Like `Cwd`, it does not skip forks.

`ProjectContext` discovers instruction files on the session's probe, from the
filesystem root through the lexically normalized absolute `working_directory`.
In each directory the first readable candidate wins, in this order:
`AGENTS.override.md`, `AGENTS.md`, `AGENTS.MD`, `CLAUDE.md`, `CLAUDE.MD`.
Directories and other non-file entries are skipped; symlinks are read through.
An empty file still wins. Files are combined in ancestor-first order into one
`System` message with Pi-style `<project_context>` and
`<project_instructions path="...">` wrappers. Text is preserved verbatim except
for stripping a leading UTF-8 BOM. No files means no system message.

The hook rereads files on each agent creation, including forks; it has no
caching, descendant discovery, global Pi agent-directory loading, or
Git-worktree special handling. Repeated invocations append rather than replace
previous instructions. Remote
file/listing failures, invalid UTF-8, and size limits emit warning `Log` events;
disconnection and protocol failures propagate. Files are limited to 1 MiB each
and 4 MiB combined, with oversized files skipped. Cancellation drops the active
remote operation without emitting a partial prompt.

Only the `SkillsHook`, installed by Startup with `skills`, consumes `AgentDefinition.skills`. It reads
explicit locations on the session probe, resolving relative paths against the
session `working_directory`; locations accept `.md` files or directories with
`SKILL.md`. The emitted pi-style catalogue contains XML-escaped names,
descriptions, and paths, never skill bodies. `disable-model-invocation: true`
skips a skill; the first duplicate name wins. Missing/malformed skills emit
warning `Log` events and are skipped. An empty catalogue emits no system message;
a nonempty skills list with a disconnected probe errors. `selectable` remains
selection metadata. `permitted_subagents` is preserved literally and is enforced
by the Subagents tool when creating children, not as a global trusted-client API
permission boundary. Extra system text comes only from explicitly configured
`ExtraSystemPrompt` bundle payloads.

`bundles` is an ordered list of `BundleConfig` values, defaulting to `[]` in both
requests and responses.
`{"FileTools":{"read_only":false}}` installs Read, Edit, and Write in that order;
true installs only Read. `"search": true` adds Ls, Grep, and Find after Read. Both
flags default to false inside the required payload;
bare `"FileTools"` is invalid. TOML uses `{ FileTools = { read_only = true } }`. `Bash` installs `Bash`, `InteractBash`, and `CloseBash`.
`{"Goal":{"interactive_only":true}}` installs goal tools and stopping policy;
`{"AskQuestion":{"interactive_only":true}}` installs only `ask_question`, with no
hooks. Both require payload objects (bare `"Goal"` is invalid). Omitting the flag
inside either payload defaults to true: noninteractive agents get only
`StopWithoutTools` from Goal and nothing from AskQuestion. False fully enables
the bundle on noninteractive agents, including Goal persistence and continuation.
Generated server defaults include Goal with `interactive_only = true`, not AskQuestion.
TOML uses `{ Goal = { interactive_only = true } }` or
`{ AskQuestion = { interactive_only = true } }` in the bundle list.
`Subagents` installs `create_agent`, `list_agents`, and `wait_message`, and
`DirectMessages` installs `send_message`; both use the session-shared messaging
coordinator. See `../docs/GOALS_AND_SUBAGENTS.md` for
configuration, fixed limits, and persistence/fork behavior. For example:

```json
{"name": "File assistant", "bundles": [{"Startup": {"project_context": false, "cwd": false, "skills": false}}, {"FileTools": {"read_only": false}}, "StopWithoutTools"]}
```

Bundles are installed in list order, except that Startup's creation hooks run
first. Tools and hooks have no independent configuration path. Duplicate bundle
IDs, tool IDs, or tool names across bundles are rejected at component
installation, not normalized or silently deduplicated. The session manager keeps
installed owners/components by agent ID across idle worker retirement and worker
failures. Forked agents have independent owners. Installed tool/hook instances
stay agent-local; the messaging bundles share only their coordinator within a
session. Shutdown interrupts workers and closes query/session-shared services,
then waits for workers and cleans retained agent bundles in reverse installation
order with timeouts and error reporting. Probe connections
remain available during cleanup. Resources are not persisted across server restart. Definition updates are immutable full replacements: omitting
`bundles` clears the list in the new version without changing the old version or
agents pinned to it. Migration 0009 gives existing definitions an empty list.

Supported tool IDs are `Read`, `Edit`, `Write`, `Bash`, `InteractBash`,
`CloseBash`, `SetGoal`, `SetGoalStatus`, `CreateAgent`, `SendMessage`, `WaitMessage`,
`ListAgents`, `AskQuestion`, and `RecordResult`. All tools require their corresponding
bundles; configuring them as standalone tools is rejected. See `../docs/BASH_TOOLS.md` for names, waits, logs,
and environment behavior. Use `{"FileTools":{"read_only":false}}` for full file
operations or `{"FileTools":{"read_only":true}}` for Read alone, adding
`"search":true` for Ls, Grep, and Find. Native file
tools operate on the session probe and port Pi's model-facing prompts and
text/image results; they do not add Pi's UI/programmatic result metadata.
`Read` uses Pi's line/byte head truncation and default image limits. See
`../docs/FILE_TOOLS.md` for behavior, safety bounds, and compatibility limitations.

Creating an agent takes `config_id`, `name`, optional `interactive` and `hidden`
(both default `false`), and optional `model: ModelSelection`. For example:

```json
{"config_id":{"config_group":{"Custom":"examples"},"name":"worker"},"name":"Main","interactive":false,"hidden":false,"model":{"Fixed":{"model":"openrouter/vendor/model","effort":{"Fixed":"High"}}}}
```

The model selector must exactly match an allowed entry, including its effort
policy. Other selectors are `"Global"` and `"Parent"`; fixed effort policies can
be `"Global"` or `"Parent"` only when configured exactly that way. Omitted/null
selects the sole entry, or the first when `first_model_default` is true (formerly
`default`, still accepted). Registration/upsert normalizes stored
`AgentConfig.first_model_default` to true for single-model configurations;
multiple entries with `first_model_default = false` require explicit selection.
Native `create_agent` uses the same
typed selector, and its allowed-template identity prompt includes full selectors.

Agent responses include the exact definition ID and `interactive` and `hidden`
flags. `hidden` is client visibility metadata only: the server stores and returns
it without filtering agents, and forks inherit it. The `interactive` flag
is creation-time metadata available to tools and hooks, not an automatic UI or
permission mode. Explicit Goal and AskQuestion bundles use it only when their
`interactive_only` construction flag is true; false enables them on any agent. Forked agents inherit it. `CreateSession.model_config`
is optional: omission or null uses server `session_defaults`, and an explicit
`ModelConfig` overrides that default. Session responses always include the concrete
persisted configuration; session updates can replace it explicitly. Reloads,
updates, and forks do not reapply creation defaults.

`ForkedSession.agents` is a flat `Vec<Agent>`; each returned agent's `forked_from`
is the source agent ID, rather than a separate source/child tuple.

TODO: other stuff from client like configs, mcp, etc
TODO: probe api

## Implementation

Exact route templates/builders are in `src/api/routes.rs`. Wire types are grouped by
topic (`sessions`, `agents`, `configs`, `definitions`, `feeds`, ...) and
re-exported from `psa::api`; transcript events stay in `psa::api::events` and the
probe protocol in `psa::api::probes`. `src/api/client.rs` provides the async `Client`,
including typed JSON requests and SSE decoding.

`EventsQuery.span` selects the events: `EventSpan::Forward { after, through }`,
`Latest`, `Before(cursor)`, or `ContextOf { through }`. On the wire these are the
flat parameters `after`, `through`, `recent`, `before`, and `from_context_start`;
combinations that do not form one span are rejected. Only `Forward` can stream.
`results_only=true` filters durable Result events before the database limit and
filters SSE durable events as well. `ContextOf { through }` (agent routes only)
begins the page at the model context containing `through`: its opening
`NewContext` event, or the agent's first event. Continue a partial page with
`Forward { after: next_after, through }`. Event endpoints select SSE with
`Accept: text/event-stream`, or JSON with `Accept: application/json` (JSON is
the default). `Client::list_events()` requests JSON;
`Client::stream_events()` requests SSE. Only the streaming method accepts a
`Last-Event-ID` resume cursor. SSE supports provisional-to-persistent promotion.

Session views include runtime `busy`; `SessionUpdated` publishes a full `Session`
snapshot for both metadata edits and busy-state changes. There is no separate
`SessionBusy` message. Metadata writes and the supervisor's published activity
projection share the publication gate, preventing stale busy values from
overwriting newer transitions. Apply snapshots in stream order; activity-only
changes do not advance the persisted `updated_at` timestamp.
Agent views include state and cumulative token usage. A call that reported no usage
at all, such as a failed or cancelled request, adds nothing; a request rejected before
a response stream opened records zero usage. A count is null when a call that reported
other usage did not report it. `cache_write_tokens` counts reported cache writes
(currently OpenRouter chat `prompt_tokens_details.cache_write_tokens`). Totals include fork-inherited
calls and compactions, so summing across forks double-counts inherited usage.
See `../runtime/psa_server/README.md` for startup, `auth.toml`, client examples,
queue/shutdown semantics, and the trusted-client-only security boundary.

## Client queries

Client queries are ephemeral runtime requests for input, not transcript events.
They do not require `interactive: true`, a UI, or a currently connected client.
Outstanding queries are included as `queries: [ClientQueryRequest, ...]` in
forward/recent JSON event pages and SSE `snapshot` messages on the existing
session/agent event endpoints, regardless of `include_pending`. Backward history
pages requested with `before` return empty queries; merging history must not
clear current query state. Payloads from older API versions without this field
deserialize with an empty list. Replace local query state for the stream's scope
when receiving a snapshot; upsert by query ID on
`client_query_requested { query }` and remove on
`client_query_removed { session_id, agent_id, query_id }`. Query notifications do
not advance the durable event cursor. Reconnecting to the event stream recovers
outstanding requests even when no client was present when they were created.

`ClientQueryRequest` contains UUID `id`, `session_id`, `agent_id`, and `payload`:

```json
{
  "id": "ebbc9c2e-cb57-4c33-aa7b-e3c70f68ae26",
  "session_id": 1,
  "agent_id": 2,
  "payload": {
    "type": "ask_question",
    "payload": {"questions": [{"question": "Which direction?", "choices": ["Left", "Right"]}]}
  }
}
```

Post a `ClientQueryResponse` to
`/sessions/{session_id}/agents/{agent_id}/queries/{query_id}/response`:

```json
{"type": "ask_question", "payload": {"answers": [{"answer": "Straight ahead", "notes": "An optional explanation"}]}}
```

Success returns HTTP 204 with no body. The async client exposes
`respond_to_client_query(session, agent, query_id, &response)`; the route builder
is `routes::client_query_response_path`. Requests need at least one question;
question text and any supplied choices must not be blank. Answers must match
questions positionally and exactly in count, and each answer must be nonblank.
Choices are suggestions: arbitrary freeform/Other answers are valid. `choices`
defaults to `[]`, and `notes` defaults to `None`. Unknown fields are rejected.
Validation errors omit question/answer text.

Errors use the usual `ApiError`: invalid input/response is 400 `invalid_input`,
unknown or incorrectly scoped query is 404 `not_found`, already answered is 409
`already_resolved`, cancelled is 410 `cancelled`, and unavailable/overloaded is
503 `unavailable`. Queries are runtime-only and are not restored after a server
restart or copied by session forks. There is no separate query stream. The opt-in
`AskQuestion { interactive_only }` bundle exposes a native `ask_question` tool
using this API; its installation policy does not gate low-level query calls.

First valid response wins; invalid responses leave the query pending. Cancelling
or dropping the calling future removes the pending query and notifies clients.
Disconnecting a client does not cancel it. No connected client or `interactive`
flag is required, and there is no automatic answer deadline. Runtime shutdown
closes the query service and wakes outstanding callers. The registry accepts up
to 1,024 pending queries and remembers only the last 1,024 resolved/cancelled IDs;
after eviction, later responses receive 404 instead of 409/410. See
`../docs/CLIENT_QUERIES.md` for server-side usage and lifecycle details.

## Probes

`GET /probes` lists registered systems; `GET /probes/{probe_id}` fetches one UUID.
Both return flattened probe metadata (`id`, `hostname`, `os`, `architecture`,
optional `label`, absolute `data_dir`, optional absolute `home_dir`, boolean `host`),
timestamps, and live `is_active`.
`Client::list_probes` and `Client::get_probe` wrap these endpoints.

Probes authenticate `GET /probes/connect` with `Authorization: Bearer <probe_key>`.
Query parameters are `version=2` and the metadata fields above; success upgrades
to WebSocket. Invalid auth returns 401, incompatible versions/metadata return
400, and an already-connected UUID returns 409. Offline records persist.

`home_dir` is advertised from the probe process's `HOME` when it is an absolute
UTF-8 path of at most 4096 bytes; otherwise it is omitted. Legacy metadata may
omit it. It is a hint, not a guarantee that the directory exists or is accessible.

`host` defaults to false for legacy metadata. A probe reads it from root
`host = true` in the server's `config.toml` beside its selected `probe.toml`.
At most one registered probe may be host; reconnecting the same UUID is allowed.
The flag asserts a shared server filesystem: server-owned skills use their
original paths without cache synchronization on host probes. Remote probes
continue receiving synchronized skill copies.

`GET /probes/{probe_id}/directories?path=...` lists immediate children of an
absolute UTF-8 path on a connected probe. The client-authenticated endpoint is
read-only and returns an array of `DirectoryEntry` objects (`name`, `kind`,
`size`); kinds are `file`, `directory`, `symlink`, or `other`. Entry metadata
does not follow symlinks. Paths are passed unchanged, not canonicalized, and
results are not guaranteed sorted. `Client::list_probe_directory(id, path)` safely
encodes the query. A malformed path returns 400 `invalid_input`, an unknown
probe 404 `not_found`, a disconnected or overloaded probe 503 `unavailable`,
and a remote filesystem or protocol failure 502 `probe_error`. The probe's
filesystem access is not restricted to the session workspace: client keys are
trusted credentials.

Session creation requires `probe_id`, referencing a registered probe. It is
returned in session responses, remains fixed, and is inherited on fork.

### Sandbox mounts and archives

`CreateSandbox.mounts` lists host directories bound into the container. Each
`Mount` has `host_path`, `container_path`, `writable`, `host` (`existing` by
default, `create`, or `create_or_reuse`) and an optional `seed: Archive` whose
files are extracted into the directory once, when the sandbox is created. A
seed may not overwrite existing files; existing directories are merged. Seeds
total at most `MAX_SANDBOX_SEED_BYTES` (256 MiB) per sandbox as sent, and the
returned `Sandbox` record omits them. See the probe README for details.

`Archive { tar_data, compression }` is the shared directory format of skill
uploads (`NewSkill.archive`) and mount seeds: a tar of files and directories,
base64 on the wire, `compression` `None` (default) or `Zstd`. Build one with
`Archive::from_directory(path)` or in memory:

```rust,ignore
let seed = Archive::builder()
    .file("TASK.md", "Fix the failing test")
    .executable("run.sh", "#!/bin/sh\ncargo test")
    .build()?;
```

## Durable results

`EventType::Result(AgentResult::Text(String) | AgentResult::Json(Value))` stores a
completion artifact, excluded from model history. Completion policies produce
at most one per run. Failure/cancellation does not synthesize one; a database
save already accepted can still finish after cancellation. Completion modes are
the ordinary `StopWithoutTools` bundle (text), Goal (text only once inactive), or
`TypedResult { schema: ToolSchema, max_retries }` (JSON), or
`Review { model, prompt, max_rejections }` (goal mode whose goals a hidden
reviewer agent completes: text once the reviewer approves, while rejections
continue the run with its feedback; without a goal, as `StopWithoutTools`). Goal
commands are accepted by agents with Goal or Review. They are mutually
incompatible, including inherited default bundles. No policy is allowed, but provides
no automatic completion or Result. Interactive-only Goal falls back to
`StopWithoutTools` on noninteractive agents. Token-limited ordinary text can complete; running Goal continuation never
treats a token limit as completion. Non-running Goal states include Blocked: the
goal remains retained/paused while the current run settles Idle with a text Result.

TypedResult requires an explicit object-root Draft 2020-12 schema with local
references, validated offline by the server's `ResultSchema`. It installs
sequential `record_result` and a require-result hook. Whole tool arguments are
the result, without a wrapper. Validation success atomically saves Result and
Idle, acknowledging only `Result recorded.`; invalid data is a tool error and
missing normal completion reprompts. Three retries are allowed by default after
the initial violation; the fourth interrupts without a fake result. Zero fails
immediately. The budget resets only at a new non-Running to Running transition,
not midrun steering. Recovery after a committed artifact but before its tool
acknowledgment restores only the producing call acknowledgment, without another
Result or an Interrupted status. `BundleConfig::typed_result::<T>()` and
`typed_result_with_retries::<T>(n)` generate typed configuration.

`GET /sessions/{sid}/agents/{aid}/results?limit=1` returns `Vec<ResultRecord>`
newest first across the full logical fork history, respecting fork checkpoints.
`ResultRecord<T = AgentResult>` contains `session_id`, `agent_id`, `event_id`,
`source_agent_id`, `position`, `timestamp`, and `value`. The source ID is physical
storage provenance only. `AgentResult::decode::<T>()` decodes the payload, and
record `decode::<T>()` preserves the metadata. Event consumers can also use
`EventEnvelope::into_result_record()` or `EventEnvelope::decode_result::<T>()`.
Text decodes as a string, not
parsed JSON source. Client methods are `list_results`, `get_last_result`,
`list_results_as::<T>`, and `get_last_result_as::<T>`; typed mismatches return
errors.
See [durable result examples and semantics](../docs/AGENT_RESULTS.md).

## Providers and models

`Model` identifies a model by `provider: ProviderType` and `api_name: String`.
The API name is provider-specific (for example `vendor/model` on OpenRouter),
without a harness provider prefix. Rust callers construct it with
`Model::new(ProviderType::Openrouter, "vendor/model")?` or parse a slug with
`"openrouter/vendor/model".parse::<Model>()?`.
On the wire, and in configuration files and agent configs, a `Model` is always
its `provider_slug/api_name` slug string, such as `openrouter/vendor/model` or
`openai_codex/gpt-5`. Only the first slash separates the provider. Deserializing
an invalid slug fails. `ModelConfig` adds `effort` to that identity; for example,
a session's `model_config` is:

```json
{"model":"openrouter/vendor/model","effort":"Medium"}
```

Server creation defaults in `config.toml` use the same slug:

```toml
[session_defaults]
model = "openai_codex/gpt-5"
effort = "Medium"
```

For OpenRouter, use a slug such as `openrouter/vendor/model`. If the whole
`[session_defaults]` section is absent, the built-in default is OpenAI Codex
`gpt-5` with `Medium` effort. A present section requires both fields. Resolved
server configuration exposes this as `ResolvedConfig.session_defaults: ModelConfig`.

`GET /providers` returns all providers PSA supports (`Openrouter` and
`OpenAiCodex`), with `id`, `authed`, `signed_in` (the credential came from a
sign-in and is refreshed by the server), and `supports_login`. Display names are available locally through
`ProviderType::name()`. Authentication means a
credential is configured in the running server; it does not verify token validity,
model entitlement, or account balance. Credentials never appear in responses.

`PUT /providers/credential` takes `{"provider":"Openrouter","credential":"..."}`
to set or replace a credential; `credential: null` removes it. Both fields are
required. The response is a `ProviderInfo`, never the credential. The typed client
method is `set_provider_credential(&SetProviderCredential)`. Changes are applied
to future inference and catalog status immediately; in-flight inference keeps its
existing provider. External file edits are not automatically reloaded; `POST /config/reload`,
a restart, or another successful credential update loads them. Credentials are not
validated against the provider. A hand-entered credential is never refreshed. The existing
client key is full-trust: any client with it can change provider credentials and
incur spending. Protect traffic with a trusted encrypted tunnel.

`POST /providers/logins` with `{"provider":"OpenAiCodex"}` starts a ChatGPT
device-code sign-in and returns a `ProviderLogin`: `id`, `verification_url`,
`user_code`, `expires_at`, and `status` (`Pending`, `Complete`, or
`Failed { message }`). Show the code and URL to the user; the server waits for
approval in the background and saves the token set to `auth.toml`. Poll
`GET /providers/logins/{login_id}` for progress and `DELETE` it to cancel.
Finished sign-ins stay visible for ten minutes. Typed client methods:
`start_provider_login`, `get_provider_login`, `cancel_provider_login`. Signed-in
Codex tokens are refreshed shortly before they expire, before inference.

`GET /models` returns a `ModelInfo[]`. Optional `provider`, `authed`, and `pinned`
query parameters combine with AND. Omitted filters include both values; for
example `/models?provider=Openrouter&authed=true&pinned=true` lists pinned
OpenRouter models when OpenRouter credentials are configured. `authed=false`
selects models whose provider has no configured credentials.

Each entry contains the `model` slug, display `name`,
`input_modalities`, optional `context_window` and `max_output_tokens`, `cost`,
`reasoning`, `reasoning_options`, live `authed`, persisted `pinned`, and RFC 3339
`refreshed_at`. Cost values are reference USD per million tokens: `input`,
`output`, `cache_read`, and `cache_write`; null means unknown, and zero means
free in the upstream catalog. Optional pricing tiers contain `input_tokens_above`
and the rates applicable above that threshold. These are not guaranteed charges
or subscription pricing. `reasoning_options` lists selectable `effort` values
and their resolved `wire_effort`; null wire effort omits reasoning parameters.

`GET /models/lookup?provider=Openrouter&model=vendor%2Fmodel` returns one entry,
or 404 when unknown. Model names are query values so slash-containing IDs work.
`Client::get_model(&Model)` performs this lookup using the model's provider
and API name; reasoning effort is not part of model identity. `ModelLookup`
keeps flat `provider` and `model` query fields, with `model` holding the API name.

`PUT /models/pin` accepts:

```json
{"model":"openrouter/vendor/model","pinned":true}
```

`ModelInfo` and `PinModel` carry the provider only inside `model`, not as a
separate top-level field. The pin endpoint returns the updated entry.
Pins are server-wide and survive restarts and
catalog refreshes. Pinning an unknown model returns 404. Unpinning is idempotent;
it returns JSON null if that model has disappeared. Models removed upstream no
longer appear in lists, but their saved pins apply if they reappear later.

`POST /models/resync` accepts `{}` for all providers or
`{"provider":"Openrouter"}` for one. It bypasses the freshness interval, waits
for every requested provider's network revalidation, and returns HTTP 204 with
no body only if all succeed. If any refresh fails, it returns HTTP 502 with
`ApiError.code = "catalog_sync_failed"`; successful provider updates are still
retained. The Rust client returns `Result<(), ClientError>`, without a provider
list or individual result entries. Concurrent scheduled/manual refreshes share
each provider's in-flight request, and disconnecting a caller does not cancel
shared work.

The server fetches Pi's public chat catalogs on missing/stale startup and every
four hours, using ETags. Successful snapshots replace a provider's catalog
atomically. A 304 refreshes its timestamp without replacing metadata. Failures
preserve the last good catalog. No model data is bundled: a new database returns
an empty list until its first successful sync. Reads and inference never fetch
remote metadata. The Rust client exposes `list_providers`, `list_models`,
`get_model`, `set_model_pinned`, and `resync_models`.

`Effort` now accepts `Off` and `Minimal` alongside `Low`, `Medium`, `High`,
`Xhigh`, and `Max`. Before inference, known model metadata resolves mappings
(such as Minimal to Low) and rejects unsupported choices with the supported
settings. There is no silent clamping. The configured effort stays unchanged;
the resolved setting is stored in `InferenceResultStart.request_config.reasoning`
as `Omit` or `{"Effort":"Low"}`. Off is encoded as `none` on the provider wire.
For unknown models, existing inference behavior and protocol effort defaults
remain available. No token verification, login, or token refresh is added.
