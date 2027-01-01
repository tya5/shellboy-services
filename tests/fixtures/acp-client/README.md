# Fake ACP agent for handler tests

Run `python -B tests/fixtures/acp-client/fake_agent.py` with
`SHELLBOY_FAKE_ACP_SCRIPT` pointing to a JSON scenario file such as
[`scenario.json`](scenario.json). The peer uses ACP v1 JSON-RPC, one UTF-8 JSON
object per line on stdin/stdout. No network, agent installation, credentials, or
Core executable are needed. The fixture does not execute tool calls or CLI
commands; it emits scripted protocol facts only.

- `initialize` advertises `loadSession`. ACP v1 carries `configOptions` in
  session responses, not as an initialize capability. `session/new` and
  `session/load` expose one model selector; `session/set_config_option` selects
  an allowed value while idle.
- `savedSessionId` optionally makes a synthetic session loadable in a fresh
  process. `replay` is the sequence of updates sent before a load response.
- `sessionStore` names a file shared by every process of the scenario. With
  it, `session/new` returns a unique ID (ACP v1 requires one), records it there
  and audits it as `new_session` with the Thread, and `session/load` accepts
  any recorded ID, as a resumable agent that persists sessions does.
- `prompts` maps exact concatenated text blocks to sequences of actions. An
  `update` emits its supplied text, tool-call, tool-call-update, or plan
  payload. A `permission` sends the supplied `toolCall` and `options` as an
  ACP request and pauses until the client selects an offered option or
  cancels. The scenario, not that selected option, determines subsequent
  simulated tool updates. `thread_identity` echoes only `SHELLBOY_THREAD_ID`
  as a text chunk (empty if unset). A final `quiet` leaves the request pending
  without any further output until `session/cancel` returns `cancelled` on the
  original prompt. Use only the `quiet` action for a wholly silent prompt.

- A final `prompt_error` action (`code`, optional `message` and `data`) answers the prompt with that JSON-RPC error instead of a result.

- A final `stop_reason` action (`max_tokens`, `max_turn_requests` or `refusal`) replaces the prompt result's `end_turn` with that ACP stop reason.

- An `update` may also be an AIR `async_task_spawned` or
  `async_task_state_update` payload (`taskType` `shell`, `monitor` or `turn`).
  `afterPrompt` maps a prompt text to `update` and `permission` steps written
  right after that prompt's result, as an agent does when a background task
  ends and it starts a cycle of its own. They wait in the pipe until read.
  Replies to those permission requests are audited as `after_permission`.

- An `sdk_message` step, in `prompts` or `afterPrompt`, sends its params
  (`message`, optional `sessionId`) as `_claude/sdkMessage`, but only if the
  session was opened with the request for `session_state_changed` messages.

- `burstAfterNew: true` emits 128 large user updates before reading another
  request. A `burst` prompt action emits 1 to 128 large agent text updates
  before resuming the script. These exercise full pipes without timing guesses.
- `quietInitialize: true` reads `initialize`, emits a readiness line on stderr,
  and continues reading stdin without answering. `exitAfterInitialize` instead
  gives the exit status for an immediate natural exit after the handshake reply.
- Optional `SHELLBOY_FAKE_ACP_AUDIT` appends inbound method names (no payloads)
  and a final EOF marker to a test-owned file. Optional `exitCode` sets the
  peer's exit status after EOF.

Run the fixture's subprocess tests with
`python -B -m unittest discover -s scripts/tests -p test_fake_acp_agent.py`.
The existing CI script-test discovery also picks them up; this fixture does not
implement the Services handler or depend on that handler landing.

`fake_relay.py` is a separate offline peer for the binary transport test.
`cargo test --locked --bin shellboy-acp-client relay_preserves_windows_paths_across_crlf_replies`
checks literal drive-letter and UNC working folders through JSONL pipes and
CRLF replies. Running it on a non-Windows host does not verify Windows IPC.

On POSIX, `python3 -B tests/fixtures/acp-client/stalled_exchange.py CORE ACP_CLIENT`
uses an exact pinned disposable Core and the Services binary under test. It holds
a real append reply after Core accepts the write, then fails the next pull. The
handler must exit and reap the agent and stalled relay while Core is still up;
the append must not be sent again.
