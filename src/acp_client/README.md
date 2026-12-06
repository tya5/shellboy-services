# Services ACP client boundary

This internal library module implements the agent-facing side. There is no
`shellboy-acp-client` command or Core IPC integration in this slice. The existing
`shellboy-acp` binary is the opposite protocol endpoint and is unchanged.

The caller owns one `Agent` per Thread. It passes exact argv and the complete
launch environment (including Thread identity and any owner endpoint or PATH);
the transport does not supply credentials, mint identity, or start a shell.
`Agent::open` initializes ACP v1, then creates or explicitly loads one session.
Load replay is discarded rather than reported as a new prompt's output. An
unsupported or refused load is an error, not an implicit new session.

The caller may hold follow-ups, but `start_next` does not enqueue a prompt until
the prior prompt has settled. Cancellation retires a wholly unsent prompt
locally without contacting the agent. Once writing has started, cancellation
finishes the frame, sends one cancel, and waits for the matching prompt response.
In either case, `next_event` reports settlement before releasing the slot. It pumps both pipes,
including queued prompt, cancellation, and approval frames, and emits neutral events. In
ask mode the caller answers the exact approval ID through `answer_permission`.
Allow mode selects an offered allow option; the transport never executes the
requested tool or implements client terminal or file-system callbacks.

Use `check` for the launch and handshake only. It does not create a session,
send a prompt, or infer sign-in from advertised auth methods. To cancel `check`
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

## Provisional Core-side interface

`handler::HandlerClient` is an injected Rust trait for the handler's side of
[Core #612's accepted design](https://github.com/tya5/shellboy/blob/98287f114128ec624a1c2f4c09dda1eba4fcf6fa/docs/design/external-agent-backends.md).
It has one typed pull path for Turn grants, check grants and cancellation
observations. Turn appends and finishes carry the exact attempt, separate from
their operation IDs. Checks carry their own request IDs and separate launch
and reply results. Connection capability declarations are scoped by the client,
which must be bound to an authenticated owner and handler generation when a
transport exists.

The types are not serialized and do not commit Core to field names, op names
for result/declaration calls, or payload formats. Core owns receipts and
adjudication: identical retries may recover a disposition, never authorize
another prompt. A lost granted reply check can be uncertain, with no automatic
retry. There is no production trait implementation, runtime loop, side effect
from a capability declaration, or entry point. Fake-owner tests drive the real
scripted ACP process for a Turn and a launch-only diagnostic; they are not
witnesses for Core replay, handler fencing, or descendant containment.
