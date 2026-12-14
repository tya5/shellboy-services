# Run an external ACP agent from Shellboy

`shellboy-acp-client` lets Shellboy Core delegate a Thread's Turns to a local
ACP v1 agent. Core owns the Thread, Runs, and History. This is the **client**
side; [`shellboy-acp`](acp-zed.md) does the opposite, exposing Shellboy as an
ACP agent to editors such as Zed.

## Install and configure

The [Services v0.9.0 release](release-v0.9.0.md) pairs with Core v0.27.0
(native IPC 111). The [development Core pin](../.github/acp-core-pin.txt)
identifies the Core build tested with this source checkout. Update Core and
Services together.

From the Services source checkout:

```sh
cargo +1.99.1 install --locked --path . --bin shellboy-acp-client
shellboy-acp-client --help
shellboy handler connect --help
```

Install your chosen ACP agent separately using its own instructions. The owner
must be able to resolve `shellboy-acp-client`, the matching `shellboy` executable,
and the agent from its launch environment. If they are not on its `PATH`, use
absolute paths. Place `--shellboy /absolute/path/to/shellboy` before `--` to
select the matching relay explicitly. This flag selects the executable, not a
different owner. Do not run the handler directly: Core starts it on demand.

Add a connection to the running owner's `config.toml` and apply it through the
owner's normal config workflow:

```toml
[connections.local_agent]
kind = "agent"
handler = { command = ["shellboy-acp-client", "--unset-env", "ANTHROPIC_API_KEY", "--unset-env", "ANTHROPIC_AUTH_TOKEN", "--", "claude-agent-acp"] }
```

`claude-agent-acp` is an argv example, not a bundled executable or a live-agent
compatibility claim. The items after `--` are the exact agent program and
arguments. There is no shell expansion or flag splitting. Do not put secrets
in the command. The handler does not collect credentials, forward a handler
token to the agent, or install or sign in to a provider. Select the connection
on a Thread before sending a prompt. To remove it, settle its active work,
switch affected Threads to another connection, and remove the entry through
the same config workflow.

The repeatable `--unset-env NAME` option removes a variable from the agent's
launch environment; this example uses it because Claude Code prefers an
inherited API key over its subscription login.

## What a Turn supports

- Text input and streamed assistant text use ordinary Shellboy History. ACP
  tool calls and results are reported as tool facts, not Shellboy shell
  executions. The handler does not provide ACP filesystem or terminal tools
  or grant permission requests without owner authority.
- Image content in a tool result is never forwarded as base64. History holds
  a placeholder with the kind, media type and decoded byte size instead.
- Each delegated Turn launches a native ACP process with that Turn's Core
  origin, after joining the previous child. Continuity requires `loadSession`:
  the handler loads the exact saved session when supported. If the agent does
  not advertise `loadSession`, each Turn starts a fresh session, with no
  History replay. A failed load is not replaced with a new session, and an
  uncertain prompt is never replayed.
- Thread model and effort are requests, not guarantees about what runs. If
  the request differs from the last value the session reported, the client
  waits for the setter reply before prompting. An explicit setter refusal
  fails the Turn without prompting; a different reported value does not fail
  or retry the Turn. Clearing a request restores the known starting value.
- Choose the working directory when creating the Thread. An ACP session cannot
  change cwd in place (`cwd_change=false`). The client does not reopen a session
  to work around a refused edit.
- The client includes the Shellboy Guide and available Thread instructions in
  the first prompt of a new session, not again on load. They are prompt text,
  not a provider system-prompt override. A `system_prompt` connection setting
  is not supported; native agent-specific options, if any, belong to the
  agent's own configuration. The current client also refuses attachments,
  non-text prompt input, and unsupported model, effort, and token settings.

## Background work across Turns

The agent process belongs to one Turn. Each delegated Turn launches a new
process with that Turn's origin. A completed Turn's process is shut down when
the next Turn of the Thread starts; a Turn that fails or is cancelled shuts its
process down as it ends. No agent process carries work from one Turn into the
next.

Work that must outlive the Turn therefore goes through Shellboy, as the
[Agent Guide's External agents section](https://github.com/tya5/shellboy/blob/main/docs/guides/agent-guide.md#external-agents)
describes:

- `shellboy shell start -- COMMAND...` starts a background shell owned by the
  Turn's Run. The Run stays live while it runs, its end opens the next Turn
  with a `shell_ended` event, and stopping the Run stops it. It needs a Core
  that includes [tya5/shellboy#665](https://github.com/tya5/shellboy/issues/665).
- `shellboy service add` runs a Thread-owned service; its end is delivered to
  the Thread as a message and starts a new Turn.
- `shellboy wait` observes either one from a later Turn.

Background jobs or monitors started with the agent's own tools are not Shellboy
shells. Shellboy does not see them, their Shellboy CLI calls are refused once
the Turn ends, their end does not start a Turn, and the process that started
them is replaced at the next Turn. The client does not disable those native
tools; use the Shellboy commands above instead.

## Check the connection

1. **Check connection** is stage one. With the intended owner running, use
   `shellboy connection test --connection local_agent`. It launches the
   configured executable and opens one disposable catalogue session, never a
   Thread session or a prompt. The child supervisor owns best-effort cleanup.
   If the agent advertises ACP authentication status, Check reports its
   sign-in state and may include a display label for the active account. The
   label describes the check, not a later Turn or its billing. If the check
   runs out of time waiting for auth status, the catalogue is still returned
   with auth unknown. Owner shutdown cancels the check. Resume is
   reported only if the agent advertises
   `loadSession`. If resume is unavailable, Turns start fresh rather than
   continuing the prior agent session. A pass is not proof that the agent can answer.
2. **Try a reply** is an explicit `shellboy connection test --connection
   local_agent --try-reply`. It sends one small owner-provided prompt in a new,
   disposable session outside Thread History. It may consume provider quota.
   An uncertain disposition is not a failure receipt and is never retried
   automatically.

## Usage and the agent's shell

Usage belongs to the exact Turn attempt. A reported zero means **known zero**;
missing or unattributable values mean **unknown**, not zero. Cumulative session
usage or cost and context occupancy must not be converted to per-attempt usage.
The client records input, output, cache-read and cache-write counts from the
exact ACP prompt response when reported. It does not infer missing counts or
record cost, totals, or usage from session notifications.

An agent with its own shell tool can resolve `shellboy` on `PATH` if its native
sandbox permits it. This is distinct from the private handler relay and does
not turn the agent's shell into a Shellboy shell execution. Authenticated CLI
calls as the delegated Thread against the launching owner require a Core-issued
execution-scoped origin, not merely a Thread ID or a binary on `PATH`. Core issues that origin when the Thread agent process launches. The scoped origin is valid only during the issuing attempt. Core retires it when that attempt settles or is cancelled, even if the process is still running until the next Turn replaces it. Diagnostics receive no origin. This does not establish descendant containment or relax the agent sandbox, and the handler token is never forwarded.

A settled delegated attempt can show `reported_selection` in Core status: the
last model and effort values reported by that ACP session before its terminal
prompt response. These are observations, not guarantees; a substitution does
not fail or retry the Turn.
