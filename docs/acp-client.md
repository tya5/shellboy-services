# Run an external ACP agent from Shellboy

`shellboy-acp-client` lets Shellboy Core delegate a Thread's Turns to a local
ACP v1 agent. Core owns the Thread, Runs, and History. This is the **client**
side; [`shellboy-acp`](acp-zed.md) does the opposite, exposing Shellboy as an
ACP agent to editors such as Zed.

## Install and configure

[Services v0.17.0](release-v0.17.0.md) requires Core v0.35.0 (native IPC 150,
CLI contract 2). Update Core and Services together.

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
  executions. A call is forwarded once, with its complete
  input, under the agent's tool name (`_meta.claudeCode.toolName`, else the
  ACP `kind`) and not the display title. It is declared at its first
  non-null `rawInput`, which AIR sends only when complete, so a running call is
  visible while it runs. Edit and Write text arrives as ACP `diff` blocks and
  is stored as `diff` (`path`, `oldText`, `newText`) in the arguments. The handler does not provide ACP filesystem or terminal tools
  or grant permission requests without owner authority.
- Image content in a tool result is never forwarded as base64. History holds
  a placeholder with the kind, media type and decoded byte size instead.
- Later Turns reuse the live ACP process and session for the same Thread and
  working directory. Core says which session to use: continue a saved one,
  start fresh, or hand off from earlier History. When a replacement process is
  needed for a saved session, the handler loads it with `session/load`.
- If the agent cannot resume that session, the handler hands off to a new one
  in the same Turn. "Cannot resume" means the agent does not advertise
  `loadSession`, or it answers the load with ACP `-32002` (Resource not found)
  and a `data.sessionId` equal to the requested ID. Any other load failure
  fails the Turn with `start_failed` at `load_session`. No replacement session is
  opened and no prompt is sent; the person can reset the Thread's agent
  session to start from its History. An uncertain prompt is never replayed.
- A Turn the client ends as failed carries Core's typed reason when it knows
  one: `start_failed` names the step and a bounded fact when the Turn's prompt
  did not reach the agent. It does not trigger automatic retry.
  Other reasons include `input_unsupported` for grant input it cannot give the agent
  (attachments, non-text input, a token setting), `agent_stopped` with the
  ACP stop reason (`max_tokens`, `max_turn_requests` or `refusal`), and
  `agent_error` with the code of the agent's JSON-RPC error reply to the
  prompt, `selection_refused` (Core #734, #739) with the rejected `field` (`model` or `effort`) and `accepted`, the live session's own options
  for it (below), and `usage_limit` (Core #737) when the error's `code` and `data`
  say the agent's plan or usage limit rejected the prompt, with `resets_at`
  (Unix seconds UTC) when the agent named the reset. That mapping lives in
  `FailureReason::from_agent_error`, beside the adapter versions it follows
  (claude-agent-acp 0.119.2: `-32003`, `data.resetsAt` RFC 3339 or
  `data.rateLimit.resetsAt` seconds; a `-32003` with neither field is an unknown
  shape and stays `agent_error`; 0.109.1: `-32603` with
  `data.errorKind` `rate_limit` and `data.rateLimit.status` `rejected`). A
  `rate_limit` status other than `rejected` is not a limit and stays
  `agent_error`. The vendor's message text is never read, and any other
  failure reports no reason. Core resumes a Turn with a future reset by
  itself (setting `recovery.auto_retry_usage_limit`); the handler only
  reports the fact and does not wait for the reset.
- Model options carry the agent's own names (Core #739). The connection check
  reports each model of the throwaway session as `{value, name}`, where `name` is
  the ACP option's `name`; the same options go in `accepted` of a refused
  selection (the live session's list for that field) and `model_name` of
  `reported_selection` (the agent's name for the reported model value, only with
  `model`). All three follow Core's bounds: at most 128 distinct values, each string
  nonblank, at most 256 bytes and without control characters. A value that does not
  fit is not offered, a name that does not fit is left out and the option stays, and a list is
  cut at 128. No alias table or version knowledge is added: a name is exactly what
  the agent reported, and the agent's description is not carried.
- The agent's own context occupancy goes with the Turn's finish (Core #745). The
  client keeps the latest ACP `usage_update` pair `{used, size}` of the running
  prompt and sends it as the finish's `context`, on any outcome. A prompt that
  reported none sends none, and the pair is cleared when the next prompt starts, so
  one prompt's pair never rides another's finish; it lives with the session, so a
  replaced session never sends its predecessor's. An update without both counters
  as whole numbers within the signed 64-bit range is not a pair and leaves the
  earlier one. Nothing is reported during the Turn and nothing is estimated: if the
  finish is refused or late, the next finish brings the next pair.
- A message sent while the agent works can join the running Turn when the
  agent advertises steering: `_meta.steering.supported` in its `initialize`
  reply, next to `agentCapabilities` (claude-agent-acp). The handler then
  declares `mid_turn_input` in the session report, never from the agent's
  name. While a prompt runs, Core offers the held messages in send order on the
  attempt's wait; the handler sends them as one `_session/steering` request,
  opted in to `promptRequired` so an idle agent never starts a turn of its own,
  and acknowledges them to Core only after the agent answers `injected`. Core
  then records them inside that Turn. Any other answer, an error, or input the
  agent cannot take as text is not acknowledged: those messages and every newer
  one stay held for the next Turn, in order, and the handler stops asking for
  the rest of that attempt (Core #730, Services #101). The same holds when Core
  refuses the acknowledgement: the agent keeps working and the Turn does not
  fail. A Stop while a steer is unanswered ends the Turn as a cancel at once:
  the handler keeps watching for Core's cancellation while the steer settles. The
  connection check carries no mid-turn field. Without steering nothing
  changes: messages wait for the next Turn.
- After opening the session and before its first prompt, the handler reports
  how it started (`loaded`, `fresh`, or `handoff`, with `not_found` when a
  saved session was unavailable). Core saves the session reference then and
  shows a History notice for every fresh start and handoff. Finish carries no
  session fields.
- Thread model and effort are requests, not guarantees about what runs. The
  agent decides which values it takes; its list is for display, not client-side
  validation. The client sends a differing choice even if unlisted and waits
  for the setter reply before prompting. A missing option category or a setter
  response with `-32602` is `selection_refused` with the live list. That code
  classifies the rejected choice, not its underlying cause; the client does
  not read the agent's error text. Other setter failures are unchanged. A
  successful setter may report a different value: the client asks again only
  if the choice or reported current value changes, or the session is new.
  The attempt reports the agent's own current selection and model name.
  Clearing a request restores the known starting value.
- Choose the working directory when creating the Thread. An ACP session cannot
  change cwd in place (`cwd_change=false`). The client does not reopen a session
  to work around a refused edit.
- Core's first-session instructions (one text Core renders from the Thread's
  instruction layers the same way as for a model Thread, plus the line to page
  History on a handoff) are passed through unchanged, and only when the handler
  creates a new session, never on load. If the agent
  advertises `sessionCapabilities.systemPrompt`, the handler sends them as the
  ACP `systemPrompt` in `append` mode on `session/new`, so they are added to
  the agent's own instructions and are not part of the prompt. It never uses
  `override`. Otherwise they are placed before the first prompt's text. In
  both cases they never enter Shellboy History. A `system_prompt` connection
  setting is not supported; native agent-specific options, if any, belong to
  the agent's own configuration. The current client also refuses attachments,
  non-text prompt input, and unsupported model, effort, and token settings.

## Background work and agent-started Turns

An agent can end its reply while its own background work still runs. With
Claude's ACP v1 AIR async-task extension the handler tracks the session's
`shell` and `monitor` tasks from `async_task_spawned` and
`async_task_state_update`. A finished task stays counted until Claude Code
reports itself idle with no prompt or cycle open: by then the agent has been
told about it, inside the Turn or in a cycle of its own. The handler asks the
adapter to forward that one message kind (`session_state_changed`); it carries
no content. Background work needs claude-agent-acp 0.95.0 or later, the first
version that reports background tasks, agent-started cycles and this state.

- Every Turn finish reports `background_pending`. While it is true, Core keeps
  the Run live and the handler keeps the agent process. Between Turns the
  handler sends `agent.background.report` only when the value changes.
- When the agent starts a cycle (`taskType: turn`) with no prompt active, the
  handler asks Core with `agent.turn.start` and leaves the cycle's output
  unread until Core answers. If Core opens a Turn, its grant has
  `trigger: agent`: the handler sends no prompt, session update or
  instructions, and reports the cycle's text, tools and permission requests
  like a prompted Turn's. The Turn ends with the cycle: `completed` finishes
  completed, `failed` failed, and `cancelled` cancelled (a Stop or interrupt,
  never shown as a failure). Usage is unknown.
- If a prompted Turn is already on its way (`turn_active`), the cycle's output
  belongs to that Turn, and the handler reads nothing until that grant
  arrives. That Turn is live, so the person sees Stop meanwhile.
  Without an option change the prompt goes out immediately. With a change, the
  Turn reads the follow-up to its end, sets the option, then sends the prompt.
  A refused setter leaves the follow-up's output in the Turn and sends no
  prompt. A refusal before the Turn starts reading can re-offer the cycle to
  Core. If the Run has ended, is stopping or waits for recovery, the handler
  cancels the cycle and reports no pending work.
- The Turn reads the same wire during the setter: its reply belongs to the
  setter, and any cycle that starts during it belongs to the Turn. Stop sends
  no prompt. It discards late cycle output and denies old permissions, then
  waits for the cycle end and any already-written setter's reply, in either
  order. A successful reply updates the session's confirmed options. If a
  boundary is missing at the existing cancellation limit, or the pipe closes,
  the process is retired and the next grant continues the saved session.
- On direct-child exit or stdin closure, the same reader drains stdout to EOF
  or the existing shutdown grace, whichever comes first. A complete matching
  response still settles the Turn, even if it spans several reads. Otherwise no prompt is replayed. An interrupt cancels the cycle;
  background work survives it and stays reported. A process exit ends the
  work. Claude Code ScheduleWakeup and cron jobs give no pending signal and are
  not carried across the end of a Turn; use `shellboy schedule` instead.

There is no timer, polling or retry loop. A background report counts as
delivered only after Core answered it with success; after a failure the next
idle frame offers the same change again (Services #105), and every finish
carries the current value. A failed start is not repeated.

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
   `loadSession`. If resume is unavailable, a replacement process hands off to
   a new session; this does not prevent reuse of a live session. A pass is not proof that the agent can answer.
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
execution-scoped origin, not merely a Thread ID or a binary on `PATH`. Core issues that origin when the Thread agent process launches and attributes each later call to the Thread's current Turn, including an agent-started one; the handler never asks for a new origin. With no Turn open, only read-only commands are accepted. Core retires the origin when the Run ends or the process exits. Diagnostics receive no origin. This does not establish descendant containment or relax the agent sandbox, and the handler token is never forwarded.

A settled delegated attempt can show `reported_selection` in Core status: the
last model and effort values reported by that ACP session before its terminal
prompt response, with `model_name`, the agent's own name for the model value. These are observations, not guarantees; a substitution does
not fail or retry the Turn.
