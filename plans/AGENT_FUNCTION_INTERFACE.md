# One agent function, three surfaces

## Status: implemented

All steps are done. Where the implementation differs from or adds to the plan
below:

- The coherence spike (step 1) worked: blanket impls sit next to direct
  `impl Tool for Read`, so no adapter wrappers exist.
- CodeMode `help` and `prior_results` stay low-level CodeModeFunctions: they
  raise `NameError` and `IndexError`, which `FunctionErrorKind` does not map.
  `psa-help` is an agent function.
- The CodeMode stub appends "Not async; do not await." to the description of
  a function whose `is_async` is false.
- `AgentFunction::parameters()` (default `None`) lets an instance replace its
  input's schema; `create_agent` uses it to narrow choices to the installed
  templates.
- `codemode` returns `ToolText { text, error }` to flag a script error; it is
  tool-only, so it needs no `StructuredOutput`.
- `ToolOutput::delivery` is gone. The worker writes `ToolResult.delivery:
  None`; clients still read it for older transcripts. `post_message` records
  its mention deliveries too.
- `typed_bash_execute!` is gone (only a test used it); `typed_tool_execute!`
  and `typed_codemode_execute!` remain for `read`, `record_result`, `help` and
  `prior_results`.
- Migration `0047_message_delivered_events` adds the event kind and its
  payload table.

Tools, CodeMode functions and bash functions share `AgentContext`, but a
feature offered on more than one surface is still written once per surface:
`board_messages`, `new_board_messages`, `list_decision_models` and `decide`
each exist as a CodeMode function and a bash function, and `post_message` as a
tool, a `ToolFunction` wrapper and a bash function. Each copy repeats the
argument struct, the doc text, the cancellation check and the error helpers.

This plan adds one typed `AgentFunction` trait. Its input and output types convert
to and from each surface's own forms, and the existing `Tool`,
`CodeModeFunction` and `BashFunction` traits are implemented for it
automatically. The low-level traits stay for what does not fit.

## Design

### The agent function (`psa_agents::agent_functions`)

```rust
pub trait AgentFunction: Send + Sync + 'static {
    type Input: Send;
    type Output: Send;

    /// The same on every surface, and recorded with every call.
    fn id(&self) -> ToolId;
    /// snake_case; bash uses it with `-` for `_` unless it names its command.
    fn name(&self) -> &'static str;
    /// Full description: the tool schema's, the CodeMode stub's docstring,
    /// and the longer text of a command's `--help`.
    fn description(&self) -> String;
    /// One line: the bash command listing and the top of `--help`.
    /// Defaults to the description's first sentence.
    fn summary(&self) -> String { first_sentence(&self.description()) }
    fn cancellation_timeout(&self) -> Duration;

    fn execute(
        &self,
        input: Self::Input,
        context: &mut AgentContext<'_>,
        cancellation: Cancellation,
    ) -> impl Future<Output = Result<Self::Output, FunctionError>> + Send;
}

/// The message is required and is what the agent sees on every surface; the
/// kind chooses the form (error result, exception type, exit code).
pub struct FunctionError { pub kind: FunctionErrorKind, pub message: String }
pub enum FunctionErrorKind { InvalidArguments, InvalidValue, Failed, Cancelled }
```

Constructors (`invalid_value(msg)`, `failed(msg)`, `cancelled()` with a
default message) keep call sites short. Argument parsing writes its own
`InvalidArguments` messages with the existing diagnostics, which name the
field without echoing values.

Private events are staged with `context.stage_private_event`. The runtime
already saves them with the right event on each surface: the tool result, the
codemode call's result, or the bash call's `FunctionCall`.

### How each surface documents it

- Tool: the description and parameter schema go in the API tool definition
  (argument doc comments become field descriptions). `ToolSurface::system_prompt`
  adds the optional `<tools>` directions and `<rules>` items.
- CodeMode: the Python stub in the `<codemode_functions>` system message, built
  from the name, description (its docstring), schema, `is_async` and Python
  return type. Help-only registration names it there and leaves the stub to
  `help(name)`.
- Bash: one `name  summary` line in the "# Bash commands" system message.
  `--help` shows the summary, then the full description, then the clap
  argument docs.

### Opting in to a surface

A marker trait per surface holds that surface's own metadata, mostly with
defaults. The blanket impls key on these markers, so a type is only a tool,
CodeMode function or command when it says so. These are local traits, which
keeps coherence simple.

```rust
pub trait ToolSurface: AgentFunction {
    fn execution_mode(&self) -> ExecutionMode { ExecutionMode::Parallel }
    fn system_prompt(&self) -> ToolSystemPrompt { ToolSystemPrompt::default() }
}
pub trait CodeModeSurface: AgentFunction {
    fn is_async(&self) -> bool { false }
    fn positional_field(&self) -> Option<&'static str> { None }
}
pub trait BashSurface: AgentFunction {
    fn command_name(&self) -> String { self.name().replace('_', "-") }
}
```

### One `ToolId` per function

- `AgentFunction::id()` names the function on every surface: the
  `post_message` tool and the `post-message` command are both
  `ToolId::PostMessage`. IDs are unique within a surface; the registries are
  separate.
- The low-level traits carry it too: `Tool::id()` exists, `CodeModeFunction`'s
  optional `tool_id()` becomes a required `id()`, and `BashFunction` gains
  `id()`.
- `ToolId` (keeping its name, as a wire type) gains variants for functions
  that are not tools: `BoardMessages`, `NewBoardMessages`, `Decide`,
  `ListDecisionModels`, `CodeModeHelp`, `PriorResults`, `PsaHelp`. Its doc
  becomes "a tool or function".
- Every call records it: tool calls through the saved tool definitions, and
  `FunctionCall` events through a new `function_id: Option<ToolId>` (optional
  for old events).

### Linking calls in clients

- Each CodeMode or bash function call gets an ID when it starts:
  `context.function_call_id()`, `None` for a direct tool call. The
  `FunctionCall` event records it.
- A bash function's `tool_call_id()` becomes the latest bash tool call on its
  session: `bash`, `interact_bash` and `close_bash` update the session's scope
  when they use it. A command lands under the call that was running, and one
  from a background process under the call that last used the session. Today
  it is the call that started the session.
- `MessageDelivered` carries `tool_call_id` and `function_call_id`, filled in
  by `record_delivery`.
- The GUI keeps links on rows. A direct tool call row shows the deliveries
  with its `tool_call_id` and no function call ID. An expanded `codemode`,
  `bash`, `interact_bash` or `close_bash` row lists the `FunctionCall`s with
  its `tool_call_id`, and each of those shows the deliveries with its function
  call ID. `is_message_tool` goes.

### Converting input and output

| Surface | Input bound | Output bound |
|---|---|---|
| Tool | `DeserializeOwned + JsonSchema` | `IntoToolResult`: the text the model reads |
| CodeMode | `DeserializeOwned + JsonSchema` | `IntoPython`: a JSON value plus its `PythonType`, a return annotation or a result class |
| Bash | `CommandInput` | `CommandOutput` (exists): text, and JSON for `--json` |

```rust
pub trait CommandInput: Sized {
    type Args: clap::Args + clap::FromArgMatches;
    fn from_command(args: Self::Args, stdin: Option<Vec<u8>>) -> Result<Self, FunctionError>;
}
```

- A blanket `CommandInput` for types that are themselves `clap::Args` covers
  the common case: one input struct deriving `Deserialize`, `JsonSchema` and
  `clap::Args`, so each argument is documented once. A command whose
  arguments differ, such as `decide`'s `--question KEY=…` shorthand and state
  from stdin, uses a separate `Args` struct and implements `from_command`.
- Ready-made output types: `String` (text everywhere) and `Json<T>` (pretty
  text, a Python value typed `dict` or `list[dict]` from its schema, `--json`).
- `StructuredOutput: Serialize + JsonSchema` with one `render_text` method
  provides all three output traits: its text for tools and bash, its value
  for CodeMode and `--json`. The board listing is the example.
- `ResultClass<T>` returns a CodeMode result class (fields plus `_text`, as the
  file tools' `codemode_fields` do today) instead of a plain value.
- `Err(FunctionError)` means the call itself failed. `Ok(output)` means it
  produced a result, which may report a failure: `StructuredOutput::failure()`
  (default `None`) returns `Some(Failure { exit_code })` for a result such as
  a command that exited non-zero. The tool result is then flagged as an
  error and bash exits with that code, while CodeMode returns the object
  normally so the script can inspect it. This matches today's adapter, which
  returns a tool's CodeMode object even when the tool flagged an error. The
  lower-level output traits carry the same signal: `IntoToolResult` returns
  text plus an error flag, and `CommandOutput` gets `exit_code()` (default 0).
- Images are not supported: tool output is text. Supporting them later means
  `IntoToolResult` returning content blocks and a CodeMode rule for images,
  which the adapter refuses today.

### Blanket impls

```rust
impl<O: ToolSurface> Tool for O
where O::Input: DeserializeOwned + JsonSchema, O::Output: IntoToolResult { … }

impl<O: CodeModeSurface> CodeModeFunction for O
where O::Input: DeserializeOwned + JsonSchema, O::Output: IntoPython { … }

impl<O: BashSurface> BashFunction for O
where O::Input: CommandInput, O::Output: CommandOutput { … }
```

Each impl does the shared work once: the cancellation check before parsing,
parsing input with the existing diagnostics, and mapping `FunctionError`:

| Kind | Tool (error result) | CodeMode (exception) | Bash (stderr, prefixed with the command name) |
|---|---|---|---|
| `InvalidArguments` | message | `TypeError: message` | exit 2 |
| `InvalidValue` | message | `ValueError: message` | exit 2 |
| `Failed` | message | `RuntimeError: message` | exit 1 |
| `Cancelled` | message (`tool_interrupted` by default) | `RuntimeError: message` | exit 130 |

Registration does not change: `add_tool`, `add_codemode_function` and
`add_bash_function` take the agent function. A CodeMode registration of an
agent function uses its own blanket impl, not `ToolFunction`, so it can return a
Python value instead of text.

### Consistent low-level traits

The three low-level traits still differ in ways no surface needs. Align them
with step 2, keeping only the differences that reflect the surfaces (return
shapes, argument parsing, per-surface options):

1. **Future style.** `Tool` becomes a trait object directly, returning a
   `BoxFuture` like the other two, and the `DynTool` split goes (`Tools`, the
   installer and tests name `dyn Tool` instead). The convenience of writing an
   `async fn` moves to `AgentFunction`.
2. **One definition type.** All three have `definition()`. `Tool` and
   `CodeModeFunction` return `ToolDefinition`, and
   `CodeModeFunctionDefinition` goes. `BashFunctionDefinition` gains the full
   description next to its summary, for `--help`.
3. **Identity.** `id() -> ToolId` is required on all three (see "One `ToolId`
   per function").
4. **Result class.** One name for a CodeMode result class on both traits that
   have one (`Tool::codemode_result_type` and `CodeModeFunction::result_type`).
5. **Storage.** Either every registry stores an entry type or none does. Only
   CodeMode needs one, for its listing; the other two may store the function
   directly.
6. **Installer.** The same rules on every surface: IDs and names unique per
   surface, and a dyn variant for each `add_*` or for none.
7. **Bounds.** `Send + Sync + 'static` on all three.
8. **Typed macros.** Once most code is agent functions, keep a macro only where
   a remaining low-level implementation uses it, and give the ones that remain
   the same cancellation check and parse-error handling.

### Migration scope

The goal is to move every tool and function that fits to an agent function,
including the bash and CodeMode tools themselves. Migrating keeps each one on
exactly the surfaces it has today, through the markers:

- A tool that is only a tool gets `ToolSurface` only.
- A tool that CodeMode reaches through a `ToolFunction` wrapper gets
  `ToolSurface` and `CodeModeSurface`, and the wrapper registration goes.
  Its CodeMode return must not change: a text tool returns `String`, and a
  tool with CodeMode fields (`bash`, `interact_bash`, `close_bash`) returns a
  `ResultClass`.
- The `bash`, `interact_bash`, `close_bash`, `codemode` and `reset_codemode`
  tools become agent functions registered as tools, keeping today's surfaces.
  `codemode` and `reset_codemode` stay tool-only, never CodeMode functions or
  commands. They stage their private events (snapshot, saved output) through
  the context instead of returning them in `ToolOutput`, and `codemode`
  reports a script error through `failure()`.
- New surfaces, such as offering a tool as a bash command, are separate
  decisions.

Fits now, to migrate: `edit`, `write`, `ls`, `grep`, `find`, `bash`,
`interact_bash`, `close_bash`, `codemode`, `reset_codemode`, `ask_question`,
`export_trace`, `list_sessions`, `list_agents`, `wait_message`, `web_search`,
`web_extract`, `set_goal`, `set_goal_status`, `post_message`, and the CodeMode
and bash `board_messages`, `new_board_messages`, `list_decision_models` and
`decide`.

Probably fit as single-surface agent functions, to confirm while migrating:
CodeMode `help` and `prior_results`, and `psa-help`. They read the agent's
installed functions from the context, which it already offers.

Cannot migrate yet:

- `read`: returns images, which are not text. Needs tool output as content
  blocks and a CodeMode rule for images. Until then `ToolFunction` stays for
  it.
- `record_result`: its argument schema is configured at runtime, not a Rust
  type. Needs an input form with a runtime schema.
- `send_message` and `create_agent`: until the client-only link to the
  message they delivered stops living in `ToolOutput::delivery`. Decided
  replacement: a public `MessageDelivered { link, tool_call_id, function_call_id }`
  event that the projection skips, like `Log` and `FunctionCall`. It reaches
  clients over SSE, stays out of the model's context, and works on every
  surface through `save_events`, which also fixes the link that CodeMode drops
  today. A context helper, `record_delivery(link)`, fills in the tool call
  and function call IDs. Clients then find links from these events instead of
  `ToolOutput::delivery` and the name-based `is_message_tool`. Work:
  - `psa::api`: the event type (additive); the projection skips it.
  - `psa_store`: its payload table and encoding.
  - `psa_agents`: `AgentContext::record_delivery(link)`.
  - Clients: find the sender's side by the event's request ID, and show links
    on rows as described in "Linking calls in clients".
  - Old transcripts keep `ToolResult.delivery`; new code stops writing it and
    clients keep reading it for old events, so no data migration.
  - `post_message` can link its mention deliveries the same way.

The low-level traits and `typed_*_execute!` macros stay for these, and for
anything later that a typed agent function cannot express.

## Steps

1. **Check the blanket impls compile alongside direct impls.** A downstream
   `impl Tool for Read` next to an upstream `impl<O: ToolSurface> Tool for O`
   relies on the compiler knowing `Read` is not a `ToolSurface`. That holds
   because the marker is a local trait, but confirm it with a small spike
   first. Fallback: adapter wrappers (`AsTool(op)`, `AsCodeMode(op)`,
   `AsCommand(op)`) with the same conversion traits.
2. **Add `psa_agents::agent_functions`**, with `id()` on the base trait, and
   make the low-level traits consistent (items 1 to 7 above; item 8 after the
   migration). The trait, error, markers, conversion
   traits, ready-made outputs and the three blanket impls. Test one agent function
   exposed on all three surfaces: through `tools::execute`, through a CodeMode
   host call, and through `serve_probe_request` over `fake_probe::duplex()`.
   Cover each error kind on each surface, cancellation before parsing, and a
   successful output that reports a failure.
3. **Migrate the board functions.** `board_messages` and `new_board_messages`
   become one agent function each, exposed to CodeMode and bash, with one input
   struct. Delete the duplicates. The existing board tests are the check.
4. **Migrate decisions.** `list_decision_models`, then `decide`, which needs a
   custom `CommandInput`.
5. **Migrate `post_message`.** A tool, CodeMode function and command from one
   agent function, replacing the `ToolFunction` wrapper and the bash copy.
6. **Migrate the remaining tools that fit, a bundle at a time:** file tools
   (`edit`, `write`, `ls`, `grep`, `find`), web, subagent and session tools,
   goal, bash, then CodeMode (`codemode`, `reset_codemode`, `help`,
   `prior_results`) and `psa-help`. Each keeps its tool text, CodeMode return
   and tests unchanged.
7. **Add call linking and `MessageDelivered`, then migrate `send_message` and
   `create_agent`.** The new `ToolId` variants, `FunctionCall.function_id` and
   function call IDs, the bash scope's latest tool call, the event, and the
   client rows.
8. **Review the typed macros** (item 8 of "Consistent low-level traits").
9. **Docs.** Add an agent functions section to `.agent/skills/making-tools/SKILL.md`
   (new tools and functions are agent functions unless they need something listed
   under "Cannot migrate yet") and list `AgentFunction` among the interfaces in
   `docs/CRATE_LAYOUT.md`. No crate boundary changes: the trait lives in
   `psa_agents`, the agent functions in `psa_components`.

## Decisions

- The trait is `AgentFunction`, its error `FunctionError`, and its markers
  `ToolSurface`, `CodeModeSurface` and `BashSurface` (`ToolFunction` is
  already the CodeMode adapter).
- The summary defaults to the description's first sentence.
