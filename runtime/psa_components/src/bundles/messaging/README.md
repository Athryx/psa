# Messaging bundles

`SessionMessaging` is one session-scoped actor shared by the Subagents,
DirectMessages, and MessageBoard bundles. It tracks which agents are running so
`wait_message` (installed by Subagents) can fail fast instead of waiting when no
message can arrive, and it sends child completion reports. Any tool that
delivers a message holds `begin_operation()` while sending and calls
`note_delivery(recipient)` for each recipient, so a waiting agent is not told
"no message can arrive" while a delivery is in flight. It then records each
delivered message with `context.record_delivery(link)`, a `MessageDelivered`
event that lets clients link the sending call to the received message.

- DirectMessages: `send_message`, a private steering message to one agent by name.
- MessageBoard: `post_message` stores a numbered post in the session's board
  (`board_posts` in `psa_store`), then delivers it to each mentioned agent
  through the same steering path, with a `[Board post #N, ...]` header.
  Mentions are agent names or `everyone`, which means every other non-hidden
  agent whose definition selects MessageBoard. All mentions are resolved
  before anything is posted. A failed delivery is reported but does not undo
  the post. `board_messages(after, limit)` reads posts from CodeMode as dicts.
  `new_board_messages(limit)` reads posts after the agent's read cursor,
  skipping its own, and stages `PrivateEvent::BoardCursor` with the enclosing
  `codemode` call's result, so the cursor moves only when that result is saved.
  Later calls in the same run see the staged cursor; forks keep it.
  Forks copy posts made up to the fork point, keeping their numbers.
  Each post is also published as `StreamMessage::BoardPosted`, which the
  clients' `/board` views (a desktop tab, a TUI popup) use to stay current.
