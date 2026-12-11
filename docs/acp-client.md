# Run an external ACP agent from Shellboy

`shellboy-acp-client` lets Shellboy Core delegate a Thread's Turns to a local
ACP v1 agent. Core owns the Thread, Runs, and History. This is the **client**
side; [`shellboy-acp`](acp-zed.md) does the opposite, exposing Shellboy as an
ACP agent to editors such as Zed.

## Install and configure

This guide describes the development branch for Services #68. No stable
Core/Services pairing or released binary is declared here. Use an explicitly
paired Core build from [the development test pin](../.github/acp-core-pin.txt).
This pin is for testing, not a released or install-qualified pairing.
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
handler = { command = ["shellboy-acp-client", "--", "claude-agent-acp"] }
```

`claude-agent-acp` is an argv example, not a bundled executable or a live-agent
compatibility claim. The items after `--` are the exact agent program and
arguments. There is no shell expansion or flag splitting. Do not put secrets
in the command. The handler does not collect credentials, forward a handler
token to the agent, or install or sign in to a provider. Select the connection
on a Thread before sending a prompt. To remove it, settle its active work,
switch affected Threads to another connection, and remove the entry through
the same config workflow.

## Agent authentication

The handler does not forward inherited `ANTHROPIC_API_KEY` or
`ANTHROPIC_AUTH_TOKEN` to the agent, including during connection checks. This
lets Claude use its own existing login instead of silently choosing a key from
the owner's environment. The handler does not sign in or verify the login.

To opt one connection into using an API key, make the value available to the
owner under a separate environment variable, then map that variable in this
connection's handler arguments. For example:

```toml
[connections.local_agent]
kind = "agent"
handler = { command = ["shellboy-acp-client", "--credential-env", "ANTHROPIC_API_KEY=LOCAL_AGENT_CLAUDE_KEY", "--", "claude-agent-acp"] }
```

This passes the value as `ANTHROPIC_API_KEY` to the agent for this connection;
`ANTHROPIC_AUTH_TOKEN` supports the same opt-in. A missing or empty source fails
the handler launch instead of falling back to an inherited credential. Keep the
value out of `config.toml`, command arguments, and shared logs. Other
connections do not map the variable unless configured to do so.

## What a Turn supports

- Text input and streamed assistant text use ordinary Shellboy History. ACP
  tool calls and results are reported as tool facts, not Shellboy shell
  executions. The handler does not provide ACP filesystem or terminal tools
  or grant permission requests without owner authority.
- One ACP process/session is held per Thread. Core stores the session reference
  when a Turn completes. After restart a saved session is loaded only if the
  peer advertises `loadSession`; the client does not silently open a substitute
  session or resend a prompt whose outcome is uncertain.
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

## Check the connection

1. **Check connection** is stage one. With the intended owner running, use
   `shellboy connection test --connection local_agent`. It launches the
   configured executable and opens one disposable catalogue session, never a
   Thread session or a prompt. The child supervisor owns best-effort cleanup.
   Authentication is reported as `unknown` in this
   implementation. Resume is reported only if the agent advertises
   `loadSession`. A pass is not proof that the agent can answer.
2. **Try a reply** is an explicit `shellboy connection test --connection
   local_agent --try-reply`. It sends one small owner-provided prompt in a new,
   disposable session outside Thread History. It may consume provider quota.
   An uncertain disposition is not a failure receipt and is never retried
   automatically.

## Usage and the agent's shell

Usage belongs to the exact Turn attempt. A reported zero means **known zero**;
missing or unattributable values mean **unknown**, not zero. Cumulative session
usage or cost and context occupancy must not be converted to per-attempt usage.
The current client does not map ACP usage into Core, so its delegated attempt
usage is unknown.

An agent with its own shell tool can resolve `shellboy` on `PATH` if its native
sandbox permits it. This is distinct from the private handler relay and does
not turn the agent's shell into a Shellboy shell execution. Authenticated CLI
calls as the delegated Thread against the launching owner require a Core-issued
execution-scoped origin, not merely a Thread ID or a binary on `PATH`. Core issues that origin when the Thread agent process launches. The scoped origin remains valid across Turns in the same process and is retired when the child exits. Diagnostics receive no origin. This does not establish descendant containment or relax the agent sandbox, and the handler token is never forwarded.
