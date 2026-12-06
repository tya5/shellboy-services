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

The caller may hold follow-ups, but `start_next` does not send them until the
prior prompt has settled. `cancel` sends once and does not release that slot;
the matching prompt response settles it. `next_event` emits neutral events; in
ask mode the caller answers the exact approval ID through `answer_permission`.
Allow mode selects an offered allow option; the transport never executes the
requested tool or implements client terminal or file-system callbacks.

Use `check` for the launch and handshake only. It does not create a session,
send a prompt, or infer sign-in from advertised auth methods. The caller owns
outer cancellation and any policy for unresponsive processes. On transport or
protocol failure, discard the instance rather than replaying an uncertain
prompt. `shutdown` kills and reaps the direct child; this is not a claim about
native descendants or durable Core settlement.

Offline tests use the scripted Python agent in `tests/fixtures/acp-client`.
`SHELLBOY_TEST_PYTHON` can select the interpreter.
