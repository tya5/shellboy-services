---
name: editor-channel
description: Use an attached editor for plans and unsaved text in the current Shellboy Thread.
metadata:
  category: editor
  platforms: macos,linux,windows
---

# Use the attached editor

## Purpose

Use the editor channel attached to this Shellboy Thread to publish a plan and read or write its open text buffers. It is optional and Thread-local. It reads unsaved text on request and can request editor-mediated writes; the editor controls confirmation. Commands route to the editor channel for the current Thread; routing by Thread ID is not cross-Thread access control. The channel trusts processes of the same OS user (UID on Unix, SID on Windows).

## Not built

- No automatic prompt injection: install this recipe explicitly if you want the model to follow it.
- No disk fallback, write bypass, automatic retry, or guarantee that a published plan was displayed.

## Prerequisites

For discovery from any Thread on your selected owner, [register the extracted
Services docs and recipes as the `shellboy-services` Docs source](../../docs/install.md#register-services-docs-and-recipes).

- A Shellboy Thread with a locally attached editor channel (currently through the ACP bridge).
- `shellboy-editor` available in that Thread's shell.
- The target path must resolve inside the editor session's project. Relative paths start in the shell's current directory.

ACP can register a Thread instruction for a usable editor channel and remove
its confirmed registration on session close. Treat the instruction as guidance,
not a liveness check. See [the editor channel guide](../../docs/acp-zed.md#editor-channel--エディターチャネル)
for refusal and unconfirmed outcomes.

## Questions to ask the person

- Which editor file should be read or changed, and what exact change do you want?
- Is the editor channel appropriate for this text? A read may expose unsaved content to the model.
- What write scope or intent is still unclear? Ask only about that. Do not request a duplicate chat confirmation for an already authorized change; never ask for secret values in chat.

## Steps

1. Check the current Thread with `shellboy-editor ping`. If it succeeds, the editor channel is attached. If it returns `no_editor` (including on Windows), use ordinary file tools for saved text; unsaved editor changes are not available. Do not assume a channel in another Thread is usable here.
2. When working through several steps, publish the whole current plan at the start and whenever it changes. `plan` replaces the previous list; use `[]` to clear it. A successful command means the bridge sent the ACP update, not that the editor displayed it. Do not automatically retry an ambiguous result.

   ```sh
   shellboy-editor plan <<'JSON'
   [{"content":"Inspect the relevant file","priority":"high","status":"in_progress"},
    {"content":"Review the proposed edit","priority":"medium","status":"pending"}]
   JSON
   ```

   Keep the JSON envelope within the channel's 4,096-byte frame limit. Plans are not saved in Core History.
3. If unsaved text matters, read it through the editor instead of assuming a disk read is current:

   ```sh
   shellboy-editor read PATH
   shellboy-editor read PATH --line 1 --limit 80
   ```

   Successful output contains exact text in JSON `content`. Each UTF-8 text payload is limited to 1 MiB before JSON escaping. On `buffer_too_large`, page reads with `--line` and `--limit`. On `no_editor` or `unsupported_capability`, ordinary file tools can read saved files only.
4. Write only when the person is working in that editor and wants the change there. Send the intended complete replacement on stdin; avoid copying unsaved text into chat. Honor confirmation if the editor asks:

   ```sh
   cat replacement.txt | shellboy-editor write PATH
   ```

   The editor controls whether to request confirmation and whether to accept the write. Honor a requested confirmation. Never bypass a refusal with a disk write. The 1 MiB UTF-8 limit applies; writes are not chunked. On `reply_unknown`, the operation may have reached the editor: do not automatically retry. Stop may interrupt the shell wait but cannot undo an accepted write.

## Verification

- Confirm `ping` reports an attached editor before using editor operations.
- After a write, inspect the command result and read the buffer again if the editor accepted it. A successful bridge send alone is not proof that the editor applied the change.
- If no editor is attached, use ordinary file tools for saved text and clearly note that unsaved changes were unavailable.

## Stop/remove/revoke

This recipe creates no service, file, or credential. End the editor/ACP session through its normal UI when finished. Do not close a session to bypass a pending confirmation or to imply that an accepted write was undone.

## Use an editor-provided MCP server

On macOS or Linux, put `shellboy-mcp` on the Thread shell's `PATH`.
In a Thread opened by a new ACP session, use `shellboy-mcp list` to see the editor's stdio and Streamable HTTP offers. Inspect tools with
`shellboy-mcp tools SERVER`; call one with
`shellboy-mcp call SERVER TOOL '{}'`. Use the normal shell tool, not a new
model tool. Legacy HTTP+SSE offers are not supported. HTTP authentication uses configured headers only. An optional `--config FILE`
adds your existing user config without editing it. Do not copy environment
values into prompts, commands, or logs. After Close the session offers are
no longer available. See [ACP setup](../../docs/acp-zed.md#editor-provided-mcp-servers).

## Use a Zed project terminal

Keep ordinary work in the Thread shell. Use `shellboy-editor terminal -- python hello.py` only when the user needs Zed's project directory environment or wants to watch the process. It opens a fresh terminal task inside the current tool card, not an existing interactive terminal. There is no stdin.

Run it from the active ACP-originated Turn in the attached Thread. `no_active_prompt` means that there is no matching ACP Turn; `no_terminal` means the editor cannot start one. Do not retry automatically or switch environments silently. The command returns captured output and exit status; `--detach` before `--` returns a `terminal_id` instead. Stop that process with `shellboy-editor terminal-stop ID` in the same editor session.
