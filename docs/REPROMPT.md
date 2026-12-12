# Reprompt

The `Reprompt` bundle keeps an agent always on: it messages the agent
periodically while the agent is idle. The bundle takes no configuration
(`"Reprompt"` in JSON, `"Reprompt"` in a TOML bundle list); the schedule is set
per agent at runtime with `AgentCommand::Reprompt(RepromptCommand)`, typed as
`/reprompt` in the TUI and GUI.

## Commands

| Command | `/reprompt` arguments | Effect |
|---|---|---|
| `Show` | none | describes the schedule |
| `Set(RepromptSchedule)` | `INTERVAL[~JITTER] [--while-parent-busy] PROMPT` | sets or replaces the schedule, active |
| `Pause` | `pause` | keeps the schedule, stops reprompting |
| `Resume` | `resume` | reactivates a paused or inherited schedule |
| `Clear` | `clear` | drops the schedule |

Durations are seconds or a number with `s`, `m`, `h`, or `d`, for example
`/reprompt 10m~2m check the deploy queue`. A rejected change, such as pausing a
paused schedule or an interval under `MIN_REPROMPT_INTERVAL_SECS` (10 seconds),
returns `Failed` with the reason and saves nothing. Commands never start or stop
a run; the command record is the only transcript entry they add.

`RepromptSchedule` fields:

- `prompt` — the message text.
- `interval_secs` — minimum idle time before a reprompt.
- `jitter_secs` — upper bound of a random delay added to every wait. Omitted, it
  defaults to a tenth of the interval, at most five minutes; `0` disables it.
  Jitter keeps many agents on the same schedule, or restored together after a
  restart, from waking at once.
- `while_parent_busy` — reprompt only while the agent's subagent parent is
  running. Rejected for agents without a parent.

## Timing

Each wait is `interval + random(0..=jitter)`, measured from when the agent's run
finishes, or from when the schedule is set or restored. A run that outlasts the
interval therefore never causes back-to-back reprompts. When a wait ends:

- an agent that is running, including one working on a goal, is not reprompted;
  its schedule re-arms when that run finishes;
- an interrupted agent is skipped and the schedule keeps ticking; it resumes
  reprompting once something else resumes the agent;
- with `while_parent_busy`, a schedule whose parent is not running waits, and
  starts a fresh wait when the parent next starts a run;
- otherwise the agent receives the prompt as a `Harness` message described as
  `Reprompt`, which starts a run. Delivery is atomic in the supervisor: it only
  succeeds for an idle agent with no worker, never steering into or queueing
  behind other work.

## Persistence and restart

Every change saves the schedule as a log event in the agent's trace
(`psa.reprompt.state`). A session-scoped scheduler, one actor per session in the
session's shared components, holds the active schedules and observes run
lifecycle events. On startup the runtime calls `ComponentFactory::restore`;
`BuiltinComponents` scans agents whose definitions select `Reprompt`, reads each
schedule from its trace, starts the session's components, and hands active
schedules to the scheduler, so schedules continue without a client.

A fork inherits its source's schedule paused, so forking an always-on agent never
doubles its reprompts; `/reprompt resume` on the fork activates its own copy.
