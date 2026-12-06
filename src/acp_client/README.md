# Services ACP client boundary

This internal library module is the agent-facing side only. There is no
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
