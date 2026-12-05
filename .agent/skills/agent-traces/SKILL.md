---
name: agent-traces
description: Import, inspect, and analyze agent session traces from Claude Code, Codex, pi, or psa with the `trace` CLI. Use when asked to review what an agent did in a session, find where it went wrong, compare harness behavior, count tool use or token usage, or search a past session's history.
---

# Agent traces

A trace is a harness-neutral copy of one agent session. Claude Code, Codex, and pi
sessions are imported with `trace import`. psa sessions are exported by the
`export_trace` CodeMode function (Traces bundle). Analyze traces only through the
`trace` CLI, not by reading the JSON directly. The CLI renders and truncates long
history, which keeps it from flooding your context.

Sources: `trace/trace_cli/src/main.rs` (the CLI), `trace/agent_trace` (format,
importers, rendering, stats).

## Format in brief

```
<trace dir>/
  session.json        metadata, agent tree, tool definitions
  agents/<id>.jsonl   one linear event log per agent
  blobs/              images
```

- Each agent keeps only its active branch, as a linear list. Abandoned branches and
  harness-specific details are dropped, so the trace is lossy.
- Tool outputs are stored in full. The CLI truncates only when displaying them.
- Event ids are unique across the whole session, not just within one agent.
- Event types: `system`, `user`, `assistant`, `thinking`, `tool_call`, `context`,
  `agent_message`, `compaction`, `inference`, `model_change`, `agent_finish`.
  - A `tool_call` holds its result, shown after `->`, so there is no separate
    result event. A failed call has `error` in its header, and a call that never
    got a result shows `no result`.
  - An `inference` is one model request, with its model and token usage
    (`in`, `cached`, `out`, `reasoning`).
  - An `agent_finish` records the outcome: `completed`, `aborted`, or `error`.

## Getting a trace

```sh
trace import claude-code                 # most recent session in ~/.claude/projects
trace import codex   [SESSION.jsonl]     # ~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl
trace import pi      [SESSION.jsonl]     # ~/.pi/agent/sessions/
trace import codex FILE -o DIR --force   # choose the output dir; replace an existing trace
```

- With no source, `trace import` takes the most recently modified session. That is
  often the session you are running in, so pass an explicit path when you need an
  earlier one.
- The default output is `./traces/<harness>-<session id>`.

From inside a psa agent, use `list_sessions` and `export_trace(path=..., session_id=...)`
through CodeMode (see `help`).

## Workflow

Start broad, then narrow. Each command takes the trace directory as its first
argument.

```sh
trace list [ROOT]        # traces under ROOT (default .): harness, date, agents, events, title
trace info DIR           # metadata, cwd, duration, agent tree, totals
trace stats DIR          # per-agent tokens, cost, finishes, compactions, tool calls/errors/time
trace tools DIR          # every defined tool, with call and error counts
trace tools DIR -n NAME  # one tool's full definition and schema
```

Then read the history:

```sh
trace show DIR                          # root agent, bodies middle-truncated to 2000 chars
trace show DIR -a NAME_OR_ID            # a subagent (ids and names from `trace info`)
trace show DIR --last 20                # the end of the session
trace show DIR --from 100 --to 140      # an id range (inclusive)
trace show DIR -t user,assistant        # just the conversation
trace show DIR -x inference,thinking    # hide noise
trace show DIR --max-chars 300          # skim
trace show DIR --time                   # add timestamps
trace event DIR 123                     # one event in full, untruncated
trace event DIR 123 --json              # the stored JSON
```

Search:

```sh
trace grep DIR 'pattern'                 # regex over bodies, tool names, ids; all agents
trace grep DIR 'permission denied' -i -t tool_call
trace grep DIR 'pattern' -a NAME --context 200 --limit 50
```

Each grep hit starts with `agent#id`. Run `trace event` or
`trace show --from/--to` on that id to see its surroundings.

## Tips

- Long sessions can have thousands of events. Don't run a bare `trace show` on a
  long session. Start with `info`/`stats`, then use `--last`, id ranges, `-t`, or
  `grep`.
- To find failures, first check the per-tool error counts in `trace stats`. Then
  grep for the failure text in tool output, e.g.
  `trace grep DIR 'error|failed|denied' -i -t tool_call`. `grep` does not match
  the `error` flag in the header. Also check how each agent ended with
  `trace show DIR -t agent_finish`.
- To follow the conversation, use `-t user,assistant,agent_message`. Add
  `compaction` to see where the context was summarized.
- `show` defaults to the root agent, so pass `-a` for a subagent. `grep` searches
  every agent unless you pass `-a`. `info`, `stats`, and `tools` cover the whole
  session.
- Costs appear only when the source harness recorded them. Currently that is pi.
  Claude Code and Codex traces have token counts but no cost.
- Output piped into `head` stops cleanly.
