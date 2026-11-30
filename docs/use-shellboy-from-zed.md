# Use Shellboy from Zed (and JetBrains)

**Status: not yet tried in real Zed.** The ACP bridge passed its scripted client test, but its editor GUI has not been verified. JetBrains is also not yet tried. This guide describes the first ACP v1 slice; it does not imply features the bridge has not implemented.

Shellboy's ACP bridge is `shellboy-acp`, shipped in `shellboy-services`. It connects an editor to a running Shellboy Core owner over local stdio. Build or obtain the bridge binary and the `shellboy` CLI, then start the intended owner in a separate terminal with the data directory you want to use:

```sh
/path/to/shellboy --data-dir /path/to/shellboy-data serve
```

Leave it running. Use absolute paths below: editor-launched processes may not inherit your interactive shell's `PATH`. The bridge does not start or stop the owner. It uses the owner's configured model and credentials; editor provider settings and Claude Code/Codex logins are not passed through. The owner and bridge currently require Shellboy Core v0.19.0 / IPC 61.

## Zed

Add this entry to Zed's `settings.json` under `agent_servers` (merge it with existing entries; don't replace the whole object):

```json
{
  "agent_servers": {
    "Shellboy": {
      "type": "custom",
      "command": "/absolute/path/to/shellboy-acp",
      "args": [
        "--shellboy", "/absolute/path/to/shellboy",
        "--data-dir", "/absolute/path/to/shellboy-data"
      ]
    }
  }
}
```

Open a local project, choose **Shellboy** from Zed's external-agent/new-thread menu, and send a text prompt. The bridge creates a new Shellboy Thread with the project's directory as its working directory. Zed displays the answer as it streams and renders shell activity as tool cards/terminal output when supported by the client. Save editor buffers before asking: Shellboy reads files on disk, not unsaved editor buffers.

The bridge currently supports new sessions, text prompts, streamed text and shell activity, and cancelling the active Turn. Cancel interrupts that Turn; it does not stop the Run, so a shell may keep running in Shellboy. Existing-thread selection/replay, attachments, client MCP forwarding, reply-duty handling, and post-prompt ACP updates are not implemented in this slice.

## JetBrains

JetBrains AI Assistant supports custom ACP agents through `~/.jetbrains/acp.json`. Add an entry to its `agent_servers` object (keep other agents and settings):

```json
{
  "agent_servers": {
    "Shellboy": {
      "command": "/absolute/path/to/shellboy-acp",
      "args": [
        "--shellboy", "/absolute/path/to/shellboy",
        "--data-dir", "/absolute/path/to/shellboy-data"
      ]
    }
  }
}
```

Choose Shellboy in AI Chat and send a text prompt. Use an absolute project path and save files first. JetBrains configuration is documented by JetBrains; this bridge has not yet been tried in a real JetBrains IDE, so treat compatibility as unverified until tested.

## What stays in Shellboy

The editor is an ACP view, not the owner or the full Shellboy interface. The Thread and full saved History remain in the owner's data directory after the editor closes. Background shells can outlive the prompt; Shellboy services belong to their Thread and run independently of an editor prompt. These are not fully managed or continuously shown by this ACP slice. Reply duties also stay in Shellboy: this bridge does not yet handle ACP elicitation/replies.

To continue or inspect the Thread, open Shellboy's TUI using the **same** `--data-dir`, then use `/threads` or `/switch THREAD_ID` (the ACP session ID is the Thread ID). To inspect history from a terminal:

```sh
/path/to/shellboy --data-dir /path/to/shellboy-data thread list
/path/to/shellboy --data-dir /path/to/shellboy-data history window --thread THREAD_ID --before 20
```

In the TUI, use `/service list` to inspect that Thread's services. Use the TUI's normal awaiting-you/reply flow for human reply duties. Closing an editor does not substitute for stopping work or managing services in Shellboy.

## Moving from Claude Code or Codex in Zed

Keep your existing Claude/Codex `agent_servers` entry. Add **Shellboy** alongside it, then choose which agent to use for each new thread. If you want to switch, select Shellboy instead of removing the old entry; the existing ACP agent and Shellboy are separate runtimes.

Shellboy uses its own running owner's model, authentication, and data directory. It does not use Claude Code or Codex credentials, import their conversations, or migrate their history. Existing Claude/Codex threads stay with their original agent; start a new Shellboy thread when you select Shellboy.

## References

- [Zed: External Agents](https://zed.dev/docs/ai/external-agents)
- [JetBrains AI Assistant: Agent Client Protocol](https://www.jetbrains.com/help/ai-assistant/acp.html)
- [ACP: protocol overview](https://agentclientprotocol.com/protocol/overview)
- [Shellboy in Zed setup and verification](acp-zed.md)
