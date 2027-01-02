# Services ACP client boundary

This library implements the native-agent side of `shellboy-acp-client`. The
`shellboy-acp` binary is the opposite protocol endpoint and is unchanged.

The caller owns one `Agent` per Thread. It passes exact argv and the complete
launch environment (including Thread identity and any owner endpoint or PATH);
the transport does not supply credentials, mint identity, or start a shell.
`Agent::open` initializes ACP v1, then creates or explicitly loads one session.
Load replay is discarded rather than reported as a new prompt's output. An
unsupported or refused load is an error, not an implicit new session. The
Thread runtime alone may replace a saved session, and only when it is
definitely unavailable: no `loadSession`, or `-32002` whose `data.sessionId`
is the requested ID. Agent error replies keep only the code and that ID.

The caller may hold follow-ups, but `start_next` does not enqueue a prompt until
the prior prompt has settled. Cancellation retires a wholly unsent prompt
locally without contacting the agent. Once writing has started, cancellation
finishes the frame, sends one cancel, and waits for the matching prompt response.
Between grants the handler drains the same wire. With Claude's v1 AIR async-task
extension it tracks background `shell` and `monitor` tasks and the explicit
autonomous cycle bookends (Core #713), logging no content. A finished task
leaves the set at the agent's own forwarded `idle` with no prompt or cycle open
(Services #124). A change of pending
work between Turns goes to Core once; a cycle with no prompt active stops idle
reading until Core answers `agent.turn.start`, and a `trigger: agent` grant
then drives that cycle without a prompt. It discards other idle traffic except
config metadata and refuses requests while idle. The idle owner retires the lane on the direct
child's exit signal even if a descendant still holds stdout open. The lane
remains occupied until cleanup joins. On direct-child exit or stdin closure,
Wire drains to EOF or the existing shutdown grace. A complete matching reply
still counts if it spans several reads. The Turn driver
reads its cycle's output and the matching prompt response from that same wire.
Without an option change the prompt can merge with the cycle; with a change the
Turn finishes reading the handed cycle before sending the setter. A setter
matches only its response, and a cycle that starts during it goes to the same
Turn. A prompt response does not release a cycle owned by that Turn. Stop
discards remaining cycle output, refuses its pending permissions, and waits
for the cycle end and any written request's matching reply before reuse. An incomplete cancellation retires the child. The transport pumps both
pipes, including queued prompt, cancellation, and approval frames. In
ask mode the caller answers the exact approval ID through `answer_permission`.
Allow mode selects an offered allow option; the transport never executes the
requested tool or implements client terminal or file-system callbacks.

Use `check` for the launch and handshake. After a supported handshake it opens
one throwaway session in a private temporary folder to read the agent's model
option, then requests delete (or close) where advertised without waiting for a
cleanup response. The child supervisor joins before the scratch folder is removed. It never
sends a prompt or infers sign-in from advertised auth methods. A failed probe
only leaves the model list empty. The handler declares those model IDs, and
`model_options` when there are any; each Turn applies the Thread's model and
effort through the agent's model and thought-level options before its prompt.
An empty value restores the session's starting value; an undeclared or refused
value fails that Turn. To cancel `check`
or `Agent::open`, resolve its cancellation future and await the result to observe
cleanup. Dropping the wait also requests cleanup from the child supervisor, but
does not report its result to the caller. On transport or protocol failure, shut
down the instance rather than replaying an uncertain prompt. Explicit shutdown,
failed startup, and the diagnostic share direct-child cleanup. The supervisor
observes natural exit even while protocol I/O is idle and retains its status
for shutdown. Otherwise shutdown closes stdin, drains output while waiting for
exit, and terminates and reaps if
graceful cleanup fails. The joined exit status and whether the watchdog
requested termination are separate facts. A termination request does not imply
it caused the exit. None of this proves native descendant or durable Core settlement.

Offline tests use the scripted Python agent in `tests/fixtures/acp-client`.
`SHELLBOY_TEST_PYTHON` can select the interpreter.

## Core-side handler boundary

`handler::HandlerClient` is the injected owner boundary. Its typed bodies mirror
Core's step-one operations, not the pending CLI relay envelope. The grant's
`session` mode (`continue`, `fresh`, `handoff`) selects load or new. Before the
first prompt the runtime appends one `session` update (`loaded`, `fresh`, or
`handoff` with optional `not_found`); a session Core did not accept is retired.
Finish carries no session fields. The grant's `instructions`, one text Core renders
(Core #715) and the client passes through unchanged, go only to a new session: as an ACP `systemPrompt` append when
the agent advertises `sessionCapabilities.systemPrompt`, otherwise before the
first prompt's text. They are never sent on load or reported as output. The
runtime reuses the same native child and session for later grants with the
same Thread and cwd while Core continues that session; a grant naming another
or no session retires the live one first. It uses the handler's current claim for appends and Finish, not the
child's launch origin. Core attributes the child's later Shellboy CLI calls with
that origin to the Thread's current Turn (Core #713); no new origin is requested.
Finish carries `background_pending`, and a session with pending background work
is kept after a cancelled or failed Turn.

The prompt driver suppresses further output on cancellation. An append that
already started retains its own receipt while ACP settles; a lost receipt is
not permission to retry or claim Core finished. Tool calls get one declaration
and one terminal result per ACP id. `ToolProjection` owns that per-id state:
`tool_call`, `tool_call_update` and progress reports merge. The client
advertises AIR, and under AIR claude-agent-acp sends `rawInput` only once it is
complete, so a call is declared at its first non-null `rawInput` (a running call
is visible while it runs, and a declared call stays in History after a cancel).
A call without input is declared at its first non-`pending` status, or at turn
end. Edit and Write text, which AIR moves out of `rawInput`, comes from the ACP
`diff` content blocks and joins the arguments as `diff` (`path`, `oldText`,
`newText`). The name is `_meta.claudeCode.toolName`, else ACP `kind`, else
`other`; the display title is never the name, because Core's
History name rule rejects spaces. Permission requests without owner authority
are refused. Stage-one checks never send a prompt; their only session is the
model probe above.

`shellboy-acp-client [--shellboy PATH] -- PROGRAM [ARG ...]` is launched by
Core, not run standalone. It uses two children of the matching Core executable,
each running `shellboy handler connect` with strictly serial JSONL exchanges. A
long wait cannot block a write on the other child. Each reply must match the
protocol and operation ID; malformed or ambiguous replies close the lane,
without replaying the command or forwarding raw frames to logs. There is no
Core crate dependency. The ACP subprocess gets a filtered environment, not the
relay key. This checkout targets Core v0.35.0 (native IPC 150, CLI contract 2), pinned in
`.github/acp-core-pin.txt`; a Core with another protocol version is refused.

For an offline smoke test on Unix, build `shellboy-acp-client` with
`--features acp-smoke-witness` and pass it and the exact Core binary to
`python3 tests/fixtures/acp-client/run_core.py CORE_BIN ACP_CLIENT_BIN`.
This uses a disposable owner and the fake ACP fixture, never a real model or
external agent. It takes the protocol number from that Core (`protocol schema`),
not from a constant, and Linux CI runs it against the Core named by
[`.github/acp-core-pin.txt`](../../.github/acp-core-pin.txt). It gates the fake agent's exact cancellation reply and checks
that the replacement sees the supervisor's join record before `session/new`, checks
Core's capability-based cwd admission, and checks saved session load and
non-replay on owner restart. A peer that no longer advertises `loadSession`
hands the saved Thread off to a new session in the same Turn. The abrupt restart witness observes the active
fake process, not every descendant or platform. There is no separate
capability declaration at connect on this wire: the session report carries
`mid_turn_input` when this process's agent advertises `_session/steering`, and
held input then arrives on the attempt wait (asked with `input`, until one batch
fails to join) and is acknowledged with an `input` append only after the steer
returns `injected` (Core #730). While a batch settles, the observer keeps
waiting with `input:false`, so Core's `cancelled` ends the attempt at once even
if the steer is never answered; a settlement that cuts that wait off retires its
relay, and the next wait opens a fresh one (Services #103). Stage two, scoped origin,
and approval/usage mapping are not implemented here.
