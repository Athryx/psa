# Issues to fix

## Saves for an agent without a worker block the supervisor

`Supervisor::record_events` (`runtime/psa_agents/src/supervisor.rs`) saves
events for an agent that has no worker inside the supervisor task. It calls
`AgentManagerState::load_persisted`, which replays the agent's whole transcript
into a projection, and then appends the events.

The supervisor is the one task that answers every agent's boundaries, submits,
and commands, so every other agent waits while this runs. It runs often: every
bash function call records a `FunctionCall` event this way, not only explicit
saves. A background script calling a command such as `board-messages` in a
loop for an idle agent makes every agent wait on repeated full replays, and the
cost grows with the length of the transcript.

The save is inline on purpose. Running it in the supervisor orders it with
`spawn_worker`, so a new worker cannot load state from before the write.

Possible fix: keep that ordering without doing the work in the supervisor.
Register the write as an in-flight append (as `Publication::register_append`
does for worker saves), run it in a spawned task, and have `spawn_worker` wait
for the agent's in-flight appends (`Publication::drain_appends`) before
loading. The write also does not need a projection: appending needs the agent
row and the events, not a replay.
