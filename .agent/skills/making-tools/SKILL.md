---
name: making-tools
description: Add or update native PSA agent tools, CodeMode functions and bash commands as AgentFunctions with typed inputs and outputs, using existing AgentContext capabilities, bundles and shared prompt formatting.
---

# Making PSA tools

Use this skill whenever adding or changing a native agent tool, CodeMode function
or bash command in this repository. Paths below are relative to the repository
root.

## Capability boundary: stop instead of expanding the harness

Before implementing a tool, inspect the APIs below and determine whether they can
express its behavior. If they cannot, STOP and tell the user:

1. Which requested behavior is blocked.
2. Which existing capability is insufficient and why.
3. The smallest proposed API/protocol/runtime additions needed.

Do not add new probe operations, server endpoints, database behavior, agent/runtime
features, or AgentContext capabilities just to make the tool work. Do not bypass
these boundaries using direct database access, server-local filesystem/process
operations, private worker state, or a new transport. Wait for the user to approve
those additions as separate work. Tool registration, argument types, tool-specific
logic, prompt text, and tests are ordinary tool-authoring changes, not permission
to introduce new general-purpose capabilities.

## Agent functions: one implementation, any surface

An agent can call a function three ways: as a model-facing **tool**, from
**CodeMode** Python, or as a **bash command** in its bash sessions. Write it
once as an `AgentFunction` (`psa_agents::agent_functions`, re-exported as
`psa_components::agent_functions`) and opt in to each surface with a marker
trait. Blanket impls turn it into a `Tool`, `CodeModeFunction` or
`BashFunction`; the bundle registers the same value on each surface it offers.

- `AgentFunction`: `Input` and `Output` types; `id() -> ToolId` (the same on
  every surface); `name()` (snake_case; the command is the name with `-`);
  `description()` (tool schema text, CodeMode docstring, the body of
  `--help`); `summary()` (defaults to the description's first sentence; the
  bash listing line); `cancellation_timeout()`; optional `parameters()` for a
  schema that depends on configuration (`create_agent` narrows its choices to
  the installed templates); and `async fn execute(input, &mut AgentContext,
  Cancellation) -> Result<Output, FunctionError>`.
- Markers: `ToolSurface` (`execution_mode`, `system_prompt`, `strict`),
  `CodeModeSurface` (`is_async`, `positional_field`), `BashSurface`
  (`command_name`). Implement only the ones the function is offered on;
  adding a surface to an existing function is a product decision, not a
  refactor.
- `FunctionError { kind, message }`: the message is what the agent sees on
  every surface. The kind chooses the form: `InvalidArguments` and
  `InvalidValue` (TypeError/ValueError, exit 2), `Failed` (RuntimeError, exit
  1), `Cancelled` (exit 130; `FunctionError::cancelled()` gives the standard
  interrupted result). Use `invalid_value(msg)` for validation of parsed
  arguments and `failed(msg)` for everything else.
- Inputs: tools and CodeMode need `Deserialize + JsonSchema`; bash needs
  `CommandInput`, implemented for every `clap::Args` type. One struct can
  derive all three (`board_messages`); implement `CommandInput` by hand when
  the command line differs, such as reading the message from stdin
  (`post_message`, `decide`).
- Outputs: `String` is text everywhere. `ResultClass<T>` gives CodeMode a
  result object with T's fields whose `str()` is the text (the bash tools).
  A `StructuredOutput` (`Serialize + JsonSchema`, `render_text`) gives text,
  a typed CodeMode value and `--json`. Its `failure()`, or `ToolText { text,
  error }` for tool-only functions, reports a failed operation that still
  returns output: a tool error result, a non-zero exit, but no CodeMode
  exception. Implement `IntoToolResult`, `IntoPython` or `CommandOutput` for
  anything else.
- Cancellation before the call and argument parsing are handled for you,
  with the standard messages. Still select on `cancelled()` during long work.
- Private events are staged with `context.stage_private_event`; each surface
  saves them with its call's record. Messages a function delivers to other
  agents are recorded with `context.record_delivery(link)` so clients can
  link them; never put IDs in the model-facing text.

```rust
use crate::agent_functions::{AgentFunction, CodeModeSurface, FunctionError, ToolSurface};
use psa::api::ToolId;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExampleArgs {
    /// Absolute path, or a path relative to the session working directory.
    path: String,
}

pub struct Example;

impl AgentFunction for Example {
    type Input = ExampleArgs;
    type Output = String;

    fn id(&self) -> ToolId { ToolId::Example }
    fn name(&self) -> &'static str { "example" }
    fn description(&self) -> String { "Tool-specific description kept in this file.".into() }
    fn cancellation_timeout(&self) -> Duration { Duration::from_secs(2) }

    async fn execute(
        &self,
        arguments: ExampleArgs,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> Result<String, FunctionError> {
        // The real behavior only: arguments are parsed and the call was not
        // cancelled before it started.
    }
}

impl ToolSurface for Example {}

impl CodeModeSurface for Example {
    fn is_async(&self) -> bool { true }
}
```

A type that implements more than one surface trait has several `definition()`
and `system_prompt()` methods; call them as `Tool::definition(&x)` in tests.

### When to implement a low-level trait instead

Implement `Tool`, `CodeModeFunction` or `BashFunction` directly only for what
an agent function cannot express, and say why in a comment:

- `read` returns images, which are not text; CodeMode reaches it through the
  `ToolFunction` adapter.
- `record_result` takes an argument schema configured at runtime.
- CodeMode `help` and `prior_results` raise `NameError` and `IndexError`.

`typed_tool_execute!` and `typed_codemode_execute!` generate `execute` for
these, with the same cancellation check and argument errors as the blanket
impls. A direct `BashFunction` uses `parse_command_line` and
`render_command_result`.

## Files and required structure

- Each concrete tool or function goes in its OWN snake_case file:
  `runtime/psa_components/src/tools/` for anything offered as a tool,
  `agent_functions/` for functions offered only to CodeMode and bash,
  and `codemode_functions/` or `bash_functions/` for single-surface and
  low-level ones. Keep its argument struct, concrete struct and trait impls
  together.
- Concrete components live in the `psa_components` crate. The interfaces
  they implement (`AgentFunction` and its markers, `Tool`, `Hook`,
  `CommandHook`, `Bundle`, `CodeModeFunction`, `BashFunction`, `Installer`,
  `ToolOutput`) and shared invocation cancellation live in the `psa_agents`
  crate, which never names a concrete component. Each `psa_components` module
  re-exports its `psa_agents` counterpart.
- `psa_components/src/tools/mod.rs` only declares and re-exports concrete tools
  and the static `tool_definition(ToolId)` inventory; it owns no dispatch.
  The runtime stores installed tools as `Box<dyn Tool>`. Do not add an enum of
  tools.
- `ToolId` identifies a tool or function on every surface; add a variant for a
  new one. Every tool and function is installed by a bundle. There is no
  standalone tool configuration type, agent/defaults `tools` field, or tool
  config factory. CodeMode and bash have their own registries: bundles add to
  them with `installer.add_codemode_function(...)` (or
  `add_help_only_codemode_function` for functions listed by name only) and
  `installer.add_bash_function(...)`. IDs and names must be unique within a
  surface.
- Adjacent tools run concurrently by default (`ExecutionMode::Parallel`).
  Return `Sequential` from `ToolSurface::execution_mode` when an operation must
  be a barrier before and after its invocation; Goal setters and CodeMode are
  working examples. Do not depend on declaration-order results or on another
  parallel invocation's side effects.
- Ordinary production functions MUST use a typed input. Invalid inputs must
  not execute logic or cause side effects. Serde reports the first invalid
  field, including nested field/array paths; do not replace these errors with a
  generic success or dump the input payload into the response.

## Every tool requires a bundle

Define a Rust bundle for every tool feature, even an unrelated single unit tool;
the Traces bundle is a minimal working example. Related tools and hooks share
an owner through their bundle. Tools cannot be configured individually. Keep
each concrete tool in its own file.

- Put the bundle owner/assembly logic in `runtime/psa_components/src/bundles/<feature>.rs`.
  Register its `BundleConfig` in `psa` and construct it in
  `BuiltinComponents::build_bundle(&self, &BundleConfig, Option<&SessionBundleHandle>, child_templates)` in
  `psa_components/src/bundles/builtin.rs`, returning
  `Result<Box<dyn DynBundle>, InstallError>`. `BuiltinComponents` there is the
  `ComponentFactory` the server hands the runtime; the runtime installs bundles
  only through that factory. The runtime supplies session
  resources, not serialized configuration arguments. `Subagents` requires those
  resources to construct its owner; do not add an unbound fallback.
  `psa_components/src/bundles/file_tools.rs` is the basic working example; bundle lifecycle tests
  demonstrate state shared by two constructed tools and a hook.
- Agent definitions select ordered bundle configurations, e.g.
  `"bundles": [{"FileTools":{"read_only":false}}, "Bash"]`.
  `Bash` installs the bash tools; written bare, or as `{"Bash":{"functions":true}}`
  to also expose bash functions (see below). `CodeMode` installs a sequential
  Python REPL tool using its own bundle-owned Monty runtime.
  `FileTools { read_only, search }` requires a payload: false or omission of
  `read_only` inside that payload installs Read, Edit, and Write;
  true installs only Read. `search = true` adds Ls, Grep, and Find. Bare `"FileTools"` is invalid. TOML uses
  `{ FileTools = { read_only = true } }` in the bundle array.
  `Bash` installs Bash, InteractBash, and CloseBash. All tools require bundles;
  there is no explicit tool list on definitions, configs, or defaults.
  `Goal { interactive_only }` adds goal tools/hooks;
  `AskQuestion { interactive_only }` adds only the native `ask_question` tool, using
  existing `context.query_client`, with no hook. Both require payload objects:
  `{"Goal":{"interactive_only":true}}` and
  `{"AskQuestion":{"interactive_only":true}}`; bare `"Goal"` is invalid. TOML uses
  `{ Goal = { interactive_only = true } }` (or `AskQuestion`) in the bundle array.
  The flag defaults to true inside the payload: noninteractive agents get only
  StopWithoutTools from Goal and nothing from AskQuestion. False fully enables
  it regardless of interactivity, including Goal persistence and continuation.
  Generated defaults include Goal with interactive_only = true, not AskQuestion.
  This installation gate never restricts the
  low-level `query_client` API, which any agent can use, including offline probes.
  `Subagents` (create/list/wait), `DirectMessages` (send_message), and
  `MessageBoard` (post_message, board_messages) add session-wide tools using
  the session-shared messaging coordinator. These
  component tool IDs also require their corresponding bundle.
  Unit configuration variants serialize as strings; variants with construction
  arguments carry typed payloads. Definitions, defaults, and TOML use only
  `BundleConfig`, not identity IDs: there is no hook configuration. Every hook
  is installed by a bundle. `Startup { base_prompt, project_context, cwd, skills }`
  (flags default to true) installs DefaultStartup (with base instructions unless
  `base_prompt` is false) and ToolDefinitions, the selected
  ProjectContext/Cwd/Skills creation hooks, and SessionModelUpdate.
  `StopWithoutTools` installs the ordinary completion hook.
  `ExtraSystemPrompt { prompt: String }` owns its prompt and adds it on creation;
  there is no agent-level `extra_system_prompt` field.
  `TypedResult { schema: ToolSchema, max_retries }` installs sequential
  `record_result` and a require-result completion hook. Its schema is a raw,
  explicit object-root Draft 2020-12 schema with local references, validated
  offline by `ResultSchema` in `psa_components`. The whole argument object is the
  result, without a wrapper. Do not generate a separate fixed schema for it.
  Valid data atomically saves Result and Idle; acknowledgment is only
  `Result recorded.`. Invalid data yields an error, never a Result.
  `Review { model, prompt, max_rejections }` installs the `/goal` command
  handler over its own goal state and an after-request hook in which a hidden
  reviewer agent approves goal completion, with no model-facing tools (see
  `docs/GOALS_AND_SUBAGENTS.md`).
  TypedResult, Goal, Review, and ordinary StopWithoutTools are incompatible completion
  modes, including inherited defaults; an explicit bundle list replaces the
  defaults, so it must not also select StopWithoutTools.
  At most one policy may be configured; none is allowed but provides no automatic
  completion or Result. Interactive-only Goal supplies ordinary completion for
  noninteractive agents. Non-running Goal
  includes Blocked: retain the paused goal while settling this run with a text
  Result. Completion reports prefer Result artifacts, serializing JSON as text.
  Three retries after the initial invalid/missing completion are allowed by
  default; the fourth violation interrupts with a reason, not a fake result.
  Zero fails immediately. Reset only on a new non-Running to Running transition,
  never on midrun steering. See `docs/AGENT_RESULTS.md` for full semantics.
  Bundles install in definition order and their hooks run in that order.
  Startup must be listed first: its `agent_create` hooks emit `NewContext`,
  which clears context written by any earlier creation hook.
  Duplicate bundle IDs, tool IDs, or model-facing tool names fail installation.
  Hooks preserve their installed stage/order and are not silently deduplicated.
- Implement `Bundle::install(&mut self, agent, session, &mut Installer)` without
  filesystem/network IO. Construct shared handles once and pass clones into
  concrete tool/hook instances. Register them with
  `installer.add_tool(instance)?` and
  `installer.add_hook(HookStage::SessionUpdate, instance)`. Hooks implement
  `Hook::name()` (shown to clients) and bundles implement `Bundle::label()`.
  All four hook stages are supported. Do not merely expand a bundle into ID
  lists: that would construct its state independently for each component.
- Keep mutable long-lived shared state in an actor using the workspace `actors`
  crate when ownership/lifecycle warrants it. Bundle owners are not cloned;
  components clone only handles. Do not install duplicate components through
  multiple bundles; there is no definition-level explicit tool list.
- Implement async `Bundle::cleanup(&mut self) -> Result<(), CleanupError>` for
  graceful resource shutdown. It should be idempotent. Cleanup callbacks run in
  reverse installation order after the worker releases its tool/hook references,
  and bundle owners are dropped afterward. Each callback is bounded by
  `cleanup_timeout()` (three seconds by default). All owners are attempted even
  if one fails, panics, or times out; failures are reported rather than discarded.
  Cleanup must not depend on new session-manager requests during runtime shutdown;
  shut down the bundle's own resources/actors directly.
- If installation fails, partially installed components and owners (including
  the failing owner) follow the same cleanup path. Do not leak tasks/resources
  when registering a later component fails.
- Implement synchronous `Drop` cancellation as a fallback for owners with live
  resources. `Drop` cannot await. It must remain safe if async cleanup was never
  called, timed out, panicked, or was forcibly interrupted.
- The session-manager actor retains installed components and bundle owners by
  AgentId for the current runtime. Idle worker retirement or worker failure does
  NOT clean up that agent's bundle resources. Later worker generations borrow the
  same tool/hook instances and shared state. A fork has a different AgentId and
  gets independent owners. Runtime shutdown stops workers first, then cleans up
  retained agents concurrently, with each agent's bundle callbacks in reverse
  installation order. Probes remain connected during resource cleanup.
- Session-shared resource owners live separately in `psa_components/src/bundles/session.rs`.
  The supervisor lazily starts them through `ComponentFactory::start_session`
  and passes their type-erased handle to each agent's independent component
  installation, where the factory recovers its `SessionBundleHandle`. Share actor handles, NOT an entire
  `InstalledComponents` or mutable hook set across agents. The Subagents bundle is
  the working example. Typed logical run lifecycle callbacks feed its progress actor
  and completion hook; core agent metadata owns parentage, and ordinary typed
  steering owns message delivery. Do not duplicate hierarchy/status in bundles;
  worker retirement alone does not mean an agent completed. Shutdown closes these
  services after signalling all worker interrupts so waiting invocations can exit.
- Loading persisted state for recovery does not install bundles. Runtime resources
  do not survive a server restart; process reconnection/resumption is not promised.
  Use invocation context for current session/model settings, not only the initial
  snapshots passed to install. Ownership scopes or runtime APIs beyond the
  existing agent/session ownership and coordination APIs still require a proposal
  and user approval.

## Bash functions (commands agents call from bash)

A bundle can also install commands that the agent runs inside its Bash
sessions, for work that should not enter context through a tool call. The
agent pipes the output into `jq`, `sed`, files, and so on. These form a
registry separate from tools and from CodeMode functions.

- Offer a function as a command by implementing `BashSurface` on its
  `AgentFunction` and installing it with `installer.add_bash_function(...)`
  from the bundle that owns the feature, unconditionally. Command names are
  restricted to `[A-Za-z0-9._-]`, may not start with `.`, and must be unique
  per agent.
- Commands are exposed only when the agent's `Bash` bundle has
  `functions = true` (`{ Bash = { functions = true } }`), which calls
  `installer.expose_bash_functions()`. Otherwise installation drops every
  registered command, so bundles never need to know about the flag.
- When a feature is offered both in CodeMode and as a command, make it one
  agent function with both markers; the board (`agent_functions/board_messages.rs`)
  and decisions (`agent_functions/decide.rs`) are the examples. Put shared
  behaviour used by several functions in the bundle's module
  (`bundles/messaging/board.rs`, `bundles/decision_models/calls.rs`).
- clap supplies `--help` (summary, then the description, then the argument
  docs) and usage errors (exit 2). A `StructuredOutput` adds `--json`; a
  `String` output is text only.
- Commands run outside the agent loop, in parallel with it, with the same
  `AgentContext` as tools. Its snapshot is loaded from the database when the
  command is called; `bash_call()` gives the bash session and working
  directory, `tool_call_id()` the latest bash tool call on the session (the
  one that started it, then each `interact_bash` or `close_bash` on it),
  `function_call_id()` this call, and `probe()` may be unavailable.
  `save_events` goes through the runtime and refuses status changes. Do not
  reach into worker state. Staged private events, such as the board read
  cursor, are saved with the call's `FunctionCall` event before the output
  returns; `load_latest_private_event` sees them. Return promptly once the
  `Cancellation` fires (the caller disconnected); `cancellation_timeout()`
  bounds the wait.
- With the flag set, the Bash bundle installs `psa-help` and the hook that
  lists commands in the system prompt. A Bash session gets a command scope
  only when the agent has commands besides `psa-help`. Every call is recorded
  as a `FunctionCall` event with its function ID and function call ID.
- Test with `psa_agents::bash_functions::serve_probe_request` over
  `fake_probe::duplex()`, as `psa_agents/src/tests/bash_functions/tests.rs`
  and `psa_components/src/tests/bash_functions/tests.rs` do.

## Secrets for external services

A bundle that calls an external service with an API key gets the server's
`SecretStore` (`psa_components::secrets`, defined in `psa_models`) from
`BuiltinComponents::build_bundle` (`self.secrets.clone()`). The WebSearch
bundle (`bundles/web_search/`, tools `web_search.rs` and `web_extract.rs`) is the
working example.

- Declare each secret as a `SecretSpec` in `psa_components/src/secrets.rs` and
  add it to `SECRET_SPECS`; that list is what `GET /secrets` and the desktop
  Settings → Secrets tab show. Names are lowercase identifiers stored in the
  `[secrets]` table of `auth.toml`; `env_var` optionally overrides the saved value.
- Never put a key in `BundleConfig`: definitions are persisted and sent to clients.
- Read the secret with `SecretStore::get` when the tool runs, not at
  installation, so a newly saved key applies to running agents. A missing key
  is a tool error telling the user to set it in Settings → Secrets.
- Requests run on the server; secrets never go to probes, events, or tool
  output. Do not include them in error messages, and bound service error text.
- Read response bodies with a byte limit and select on cancellation around
  requests. Test against a local fake server with an endpoint override, and use
  `SecretStore::with_environment` so the test environment cannot leak in.

## Schemas and prompts

- Derive `Deserialize` and `schemars::JsonSchema` on arguments and nested
  types. Use the direct `schemars` dependency in `psa_components`; no crate-path
  override attribute or `llm_api` reexport is needed.
- Prefer closed argument objects (`#[serde(deny_unknown_fields)]`). Describe fields
  clearly with doc comments; descriptions become schema annotations. Keep schema
  and Serde names/defaults/optionality consistent. Custom deserializers require
  explicit matching schema annotations and tests. Schema-only annotations do not
  enforce runtime domain constraints; validate those in the typed method before
  side effects, using existing capabilities.
- `ToolDefinition::for_type::<Args>(name, description, strict)` takes an explicit
  `Option<bool>` policy. Prefer `Some(false)` for non-strict mode; `None` uses
  provider defaults. Missing fields and explicit null are distinct. Do not convert
  optional/defaulted fields into required nullable fields just to satisfy a
  provider. Pass `Some(true)` only for a schema that passes the
  shared strict checks, including closed nested objects and all properties
  required. Verify strict support rather than stripping constraints.
- Static `tool_definition(ToolId)` returns `Option<ToolDefinition>`; it returns
  None for `RecordResult`, whose installed instance carries the exact configured
  schema, and for IDs that are not tools. Expose instance definitions rather
  than inventing a static fallback.
- CodeMode stubs append "Not async; do not await." to the docstring of a
  function whose `is_async` is false; do not repeat it in the description.
- Use `ToolSchema::from(serde_json::Value)` only as a deliberate raw-schema escape
  hatch, not the normal tool-authoring pattern. Provider serialization and schema
  validation belong to `llm_api`, not individual tools.
- Keep tool-specific descriptions, directions, rules, errors, and response-formatting
  strings directly in the tool's own file. They do NOT have to go in
  `runtime/psa_agents/src/prompts.rs`. Inline strings in trait methods are fine; use local
  helpers only when they clarify formatting or avoid meaningful duplication.
  Field doc comments are the schema's local field documentation. Reserve the
  shared `prompts` module for genuinely shared harness text and utilities such as
  `text`, argument-error formatting, and `truncate_middle`.
- `ToolSystemPrompt.tools` is optional tool-specific usage guidance;
  `ToolSystemPrompt.rules` contains shared rules. The definitions hook renders
  these as tools/rules system messages and deduplicates rules. Explain argument
  names, units, path resolution, side effects, and truncation behavior consistently
  with the generated schema. Do not hardcode a second schema in prompt strings.

## API available to tools

Inspect the actual definitions before use; these are capabilities, not permission
to reach around their ownership or lifecycle rules.

### `AgentContext` (`runtime/psa_agents/src/agent_context.rs`)

- `agent()`, `session()`, `definition()`: the invocation's snapshots. Session
  metadata includes the working directory, model, and probe identity. Definitions
  are pinned versions, not mutable global configuration.
- `model_config()`: the model of the agent's current context. `tools()`:
  available tool instances. There is no projection; load transcript events
  with the trace queries below when a tool needs them.
- `probe() -> Result<&ProbeHandle, ProbeError>`: the invocation's remote connection;
  it can be unavailable. Do not silently fall back to the server's filesystem.
- `runtime() -> &RuntimeHandle`: async session/agent facade described below.
- `query_client(query, &mut cancellation).await`: sends a typed `psa::api::ClientQuery`
  scoped to the invocation's session/agent and waits for `ClientQueryResponse`.
  The runtime owns pending requests; clients receive them through existing SSE
  streams and respond through the query-response endpoint. No connected client,
  probe, or `interactive` flag is required. Requests wait until answered,
  cancelled, or runtime shutdown; wrap/drop the future for a caller-defined
  timeout. Dropping the future removes its pending request, including during
  registration. Errors use `psa_agents::client_queries::ClientQueryError`; map them
  intentionally to tool/hook results. Query plumbing does not write transcript
  events or automatically change agent status. See `docs/CLIENT_QUERIES.md`.
- Tools, CodeMode functions and bash functions see a snapshot of the agent,
  session, definition and model taken when the call started. `save_events`
  uses an actor mailbox to the worker's single persistence owner and refreshes
  the saving invocation's snapshot; it does not refresh peers. `refresh()`
  brings a snapshot up to date. Hooks retain their direct worker context. A dropped save waiter cannot retract
  an already enqueued commit; do not bypass this path with direct database writes.
- `save_events(&[NewEvent]).await`: persists and publishes auxiliary events and
  updates the snapshot. `save_event_batch(&[EventBatchItem]).await` uses the
  same worker-owned path for public events and server-private attachments; a
  private item must follow its public anchor in the same atomic batch. Only the
  public events are published and returned. The worker separately persists
  the tool's output as the tool result and atomically attaches its private
  events; do NOT duplicate that response as an auxiliary event.
- `record_delivery(link)`: records a `MessageDelivered` event for an agent
  message the call sent, with `tool_call_id()` and `function_call_id()`, so
  clients link the call to the message in the recipient's transcript.
- `tool_call_id()`: the tool call running, or that a CodeMode or bash function
  runs under. `function_call_id()`: the CodeMode or bash function call, as
  recorded in its `FunctionCall` event; `None` for a direct tool call.
- `stage_private_event(PrivateEvent)` attaches a private event to the call's
  record: a tool's result (a CodeMode function's goes on the enclosing
  `codemode` call's result), or a bash command's `FunctionCall`. Staged events
  are shared with `child_invocation()` contexts, one per kind (the latest
  replaces earlier ones), and `staged_private_event(kind)` reads one back. The
  worker saves them only if the tool returns. Hook contexts cannot stage.
  Durable `EventType::Result` completion artifacts are separate metadata excluded
  from model history, not ordinary tool responses. Never synthesize one merely
  because a run failed/cancelled, or duplicate a completion within a run.
  Cancellation before commit produces no result, but an accepted database save
  cannot be revoked and may complete after cancellation. Recovery after a typed
  artifact commit but before its acknowledgment restores only the producing
  call acknowledgment, with no duplicate Result or Interrupted status.
- Async trace queries: `load_events(range)`, `load_all_events()`,
  `load_context_window()`, `load_events_since_last_inference()`,
  `load_last_inference_result()`, and `load_agent_envelopes(range)`. These are
  scoped to the agent, including inherited fork history. Use them rather than SQL.

### `RuntimeHandle` (`runtime/psa_agents/src/runtime_handle/mod.rs`)

Existing async operations cover agent-definition create/get/list/update;
session create/get/list/update/fork; agent create/get/list (including immutable
`subagent_parent_id`); attributed `send_subagent_message`; busy queries; and
submit/steer/resume/interrupt requests. `wait_for_steering(session, agent,
&mut cancellation)` is a cancellation-safe, non-consuming, level-triggered wait
for queued steering; it returns `Cancelled` on cancellation and `Unavailable` on
shutdown. `await_result(session, agent, after, &mut cancellation)` waits for a
durable result using publication notifications; `after` excludes older artifacts.
Stopped/failed agents without a matching result return `ResultUnavailable`.
Agent creation accepts `hidden` visibility metadata; the server does not filter it.
`load_agent_events(session, agent, range)` validates session ownership
before scoped cross-agent trace reads. Use these facade methods for persistence,
publication, and runtime coordination rather than manipulating their internals.

### `ProbeHandle` (`runtime/psa_agents/src/probes.rs`)

Existing remote operations are `read_file`, `write_file`, `list_dir`, `create_dir`,
`upload_dir`, `download_dir`, and `spawn`. `list_dir` returns collected directory
entries; file/archive/process operations return streaming calls. Paths must be
absolute UTF-8 paths on the PROBE. Resolve relative tool paths against
`context.session().working_directory`, never the server process working directory.

`psa::api::probes::Command` builds process requests (program, arguments, cwd,
environment, and stdio). Streaming `Call` exposes `sender.write(0, bytes)`,
`sender.close_stdin()`, `next_event()`, `signal()`, `kill()`, `wait()`, and
`into_output()`. Data events identify streams (stdout=1, stderr=2). Respect flow
control: consume output concurrently with large stdin writes, and drain both
output streams. `into_output()` collects all output and is unsuitable for
unbounded output. Dropping a live call requests remote cancellation.

### Cancellation and output

- All IO must be async. Keep mutable long-lived state owned by the appropriate
  actor/task; tools only use capabilities exposed to them.
- Use `Cancellation::is_cancelled()` and/or select on `cancelled()` during long
  operations. The initial check before the call does not replace cooperative
  cancellation within the actual logic. Do not detach uncancellable work. The
  grace timeout is for cancellation cleanup, not a normal operation deadline.
- Return the output, or a `FunctionError` whose message the agent can act on.
  Ordinary validation, missing paths, process failures, and probe errors should
  become useful errors without leaking credentials or the complete argument
  payload. Low-level tools return `ToolOutput::success(content)` or
  `ToolOutput::error(content)`, with `prompts::text(...)` for text blocks.
- An error result does not change agent execution status. Use existing context
  events/facades for an intentional status/session change; do not mutate runtime
  state directly.

## Truncation policy

When no behavior is specified, prefer middle truncation using
`prompts::truncate_middle(text, max_bytes)` for bounded model-facing text.
It retains BOTH the beginning and end, inserts a visible middle-truncation
marker, respects UTF-8 boundaries, and counts the marker within the byte budget.
It returns `Cow<str>` (borrowed when unchanged). Tiny budgets use a shorter marker.

Explicit tool requirements take precedence over that default. When replicating
Pi tools, follow Pi's behavior, including `read`'s head truncation at 2,000 lines
or 50 KiB and its exact continuation notices. Do not substitute middle truncation
when compatibility requires another policy. Keep compatibility-specific
formatting in the tool's file; reuse the common middle helper when middle
truncation is appropriate rather than inventing another version.

Choose and document an output budget, and never split UTF-8 characters with
arbitrary byte slicing or `.truncate()`. Bound reads/stream buffers WHILE
collecting output: truncating after collecting unbounded data is not a memory
limit. For a middle-truncated streaming preview, retain bounded head and tail
buffers. For a Pi-compatible read, retain the bounded selected prefix while
counting the remaining input for continuation notices. Apply bounds to errors too.
The typed argument error formatter already uses the shared middle truncation.

## Tests and finishing

Test the generated schema AND execution behavior on each surface the function
is offered on (`psa_agents/src/tests/agent_functions/tests.rs` shows one
function tested through all three): valid typed delegation;
missing, extra, wrong-type, and nested/array arguments; no side effects on invalid
input; cancellation; probe failures; and byte-bounded Unicode output following
its specified truncation policy (retaining both ends for middle truncation).
Use the existing probe/context fixtures rather than new harness features:
`psa_agents`' `testing` feature provides fake tools, hooks, and bundles
(`bundles::testing`), a fake probe (`probes::fake_probe`), a tool-execution
fixture (`agent_manager::testing`), and lifecycle and supervisor fixtures
(`supervisor::testing`). Add regression tests for provider serialization when changing
schema behavior. Run `cargo fmt --all` and relevant tests. Workspace builds need
prepared probe assets as documented in `runtime/psa_probe/README.md`.
