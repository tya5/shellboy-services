# Slack mentions as Shellboy requests

`shellboy-chat` connects out to Slack Socket Mode. It needs no inbound port,
Slack signing secret, user token, or Core change. This slice accepts human bot
mentions in explicitly mapped channels. It does not accept DMs, read Slack
history, relay attachments, or support Teams.

1. In an approved workspace, create an internal Slack app from [the manifest](manifest.json).
   Have the workspace admin approve and install it. Create an app-level token
   with `connections:write`. Save that token and the installation's bot token
   to two separate private files, one token per file. Do not paste tokens into
   a Thread, service command, or the JSON configuration. The manifest includes
   `im:history` for the approved scope set but does not subscribe to DM events.
2. Invite the bot to each mapped channel. Map channels only if everyone who can
   mention the bot there is allowed to submit requests to that Thread and see
   its answers. A mapping does not identify individual Slack users to Core or
   isolate Slack subthreads from each other: use dedicated Shellboy Threads
   and least-privilege model tools. Do not route a public or Slack Connect
   channel to a Thread that can divulge private data.
3. Create a dedicated local state directory and protect its ACL, the config,
   and both credential files (on Unix: directory `0700`, files `0600`). Use
   absolute paths. Set `team` to the installed workspace ID, and map Slack
   channel IDs to full Shellboy Thread IDs. Run against an already-running
   Core owner (v0.19.0 or newer) on the selected data directory.

```json
{
  "core": "/opt/shellboy/bin/shellboy",
  "core_config": "/srv/shellboy/config.toml",
  "data_dir": "/srv/shellboy/data",
  "state_dir": "/srv/chat/state",
  "app_token_file": "/srv/chat/private/app-token",
  "bot_token_file": "/srv/chat/private/bot-token",
  "team": "T0123456789",
  "channels": { "C0123456789": "YOUR_FULL_SHELLBOY_THREAD_ID" }
}
```

Start it from an administrator-selected management Thread, or use an OS
service manager. Example for a POSIX owner shell:

```sh
shellboy --config /srv/shellboy/config.toml --data-dir /srv/shellboy/data \
  service add --thread MANAGEMENT_THREAD --name slack-chat \
  --command 'exec /opt/shellboy/bin/shellboy-chat --config /srv/chat/chat.json'
```

**Credential boundary:** The program does not print tokens or pass them to Core.
If it and model shells run as the same OS user, keeping files private from the
model is only a convention; same-user code may read files or process state.
Separate OS accounts with enforced ACLs are the security boundary. A Core
managed service runs as its owner, so registering it on a model's owner does
not create that boundary. This slice does not grant cross-account owner access;
use same-account mode only for trusted workloads. For untrusted workloads,
require an administrator-reviewed restricted cross-account route before use;
see [team transport](../../docs/team-transport.md) for the isolation design.

**Recovery:** The bridge saves the message key, fixed route and epoch-bound
operation ID, then sends the Core ask over stdin. It saves the receipt before
acknowledging Slack. Slack may redeliver pending events; they use the saved
operation ID, not a new ask. The bridge does not buffer message text on disk
and does not guarantee Slack will redeliver after an outage. A restart can
resume waiting for saved asks. If Core refuses the saved operation, inspect its
receipt (`shellboy operation get --operation ID`); do not replace the operation
ID on an uncertain result. For replies, the bridge posts only the saved reply
node into the mention's original parent, with long answers split at character
boundaries and a note. An uncertain or partial Slack post is not automatically
repeated; compare the saved `posting` entry to the destination thread before
manual reconciliation. `chat.json` stores identifiers, route and status only.
Use one bridge per state directory and preserve that directory across restarts.
Intake refuses when it reaches 4,096 entries or the state size limit; operators
must reconcile and archive the state with the bridge stopped, not delete
undelivered entries or discard deduplication data while events can redeliver.

Validation: loopback Socket Mode and fake Core fixture. Real Slack workspace
and deployment on a real Windows or EC2 host: **not run**.
