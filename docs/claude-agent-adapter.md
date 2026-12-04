# Claude Code Agent Thread adapter (feature trial)

`shellboy-claude-adapter --claude /absolute/path/to/claude capabilities` prints
`v=1` and `resume`, each followed by LF, without launching the configured executable. Core's
versioned invocation is:

```text
shellboy-claude-adapter --claude /absolute/path/to/claude run --version 1 \
  --thread THREAD --turn TURN --model MODEL --session SESSION [--effort EFFORT] [--resume]
```

`SESSION` is the opaque UUID allocated once and retained by Core for the
bound Thread. The adapter uses `--session-id` for a new session and exact
`--resume` with the same UUID on later Turns. An unavailable existing session
is a failure, never a fresh session. Streaming and graceful interruption are not
advertised; Core owns process-tree stop and the final Turn commit.

The adapter reads one UTF-8 input (at most 1 MiB) to EOF. It passes the input to
the installed Claude Code CLI without a shell, in plain `claude -p` mode.
The adapter buffers up to 1 MiB of UTF-8 output and only emits it after a
clean vendor exit. It does not parse vendor output or add a terminator.
A nonzero exit, invalid UTF-8 or an overflow produces no answer bytes.
Core treats Stop and an interrupted handoff as potentially having side effects;
the adapter does not retry.

The CLI uses its own login. The adapter neither handles subscription tokens
nor uses the Agent SDK. It passes only the OS login context and scoped local
Shellboy CLI environment. It neither overrides the user's permission mode
nor configures a permission prompt tool. This feature cut is fixture-tested,
not a live Claude Code, Windows, or published package qualification.

## Permission prompts: source evaluation only

[Claude Code](https://code.claude.com/docs/en/cli-reference#cli-flags) can
route a non-interactive prompt to an MCP `--permission-prompt-tool`, without
an SDK. It expects an allow/deny result for that tool invocation, and some
classes of interactive MCP tools still cannot be approved this way.
[Codex app-server](https://developers.openai.com/codex/app-server/#approvals)
uses request IDs and vendor-specific command/file/network decisions;
[ACP](https://agentclientprotocol.com/protocol/prompt-turn) uses
`session/request_permission` and cancels pending requests on Turn cancellation.

An opt-in adapter could ask the person an existing Shellboy typed Ask with a
one-shot allow/deny choice, then map the exact saved answer back to the still
pending vendor request. No new Core transport is indicated. A later witness
must bind the vendor request and approved parameters to that exact Ask and
Turn, deny on missing/declined/unreadable answers, and fence replies after
cancellation or vendor settlement. It must not enable persistent approvals or
bypass the vendor's rules. The bridge is not part of v1.
