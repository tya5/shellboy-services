# Optional Claude Code Stop hook

Start with the manual [skill](SKILL.md). Enable this hook only for a trusted project and a dedicated, exact inbox name assigned to this terminal. It requires a matching Core and CLI with `shellboy message ignore --help`, `shellboy` on `PATH`, and either POSIX `sh` with `jq` or PowerShell 7 (`pwsh`). Installation does not start Claude Code or change its permissions.

## Configure

**Enable this hook only when it is the sole Stop hook that can continue the effective Claude Code session.** `stop_hook_active` is shared: it can be true after another Stop hook continued the session, even if Shellboy never showed the inbox. Check all effective hooks, including user, project, local, managed, plugin, and launch settings. Do not use `/goal` in this session: it adds a session-scoped Stop hook. If you cannot ensure that no other Stop hook can request continuation, leave this hook disabled and check your inbox manually.

Use one `Stop` entry, replacing any older advisory Stop entry from this recipe. Merge it into your own `~/.claude/settings.json` (or your project's `.claude/settings.local.json`), preserving unrelated hooks. Alternatively save the same JSON as a separate personal file and select it per launch with `claude --settings /absolute/path/to/stop-hooks.json`. The flag adds settings; it does not isolate the launch from hooks configured elsewhere. The same sole-continuation rule applies to both setup methods. Do not configure this Stop hook in both places.

```json
{
  "hooks": {
    "Stop": [{"hooks": [{"type": "command", "command": "sh '/absolute/path/to/claude-stop.sh'"}]}]
  }
}
```

For PowerShell, use `pwsh -NoProfile -File "/absolute/path/to/claude-stop.ps1"` as the `command` string (escape the inner quotes and any Windows backslashes in JSON). Adjust either path to your installed files. The optional existing SessionStart entry can still run `claude-hook.py` with Python 3; it only adds context. See the [Claude Code hooks reference](https://code.claude.com/docs/en/hooks#stop).

Set the exact name in the environment of the interactive launch, for example:

```sh
export SHELLBOY_TERMINAL_INBOX='claude-a'
claude --settings /absolute/path/to/stop-hooks.json
```

In PowerShell use `$env:SHELLBOY_TERMINAL_INBOX = 'claude-a'` before `claude --settings C:\path\to\stop-hooks.json`. Use `claude` with no settings flag when using your own settings file.

## What Stop does

- No open asks: allow Stop.
- Open asks and `stop_hook_active: false`: block Stop once with the exact Ask IDs. Read their full bodies and reply through Core.
- Open asks and `stop_hook_active: true`: call `shellboy message ignore` once per open ID and allow Stop. Core notifies the sender and releases its wait. An Ask arriving during the continuation may be ignored without being shown; the sender can ask again. Ignore is not a decline or sender cancellation.

The hook reads the exact named inbox before taking any action. If it cannot read a complete listing it allows Stop without ignoring anything and reports the problem. Unconfirmed ignores are not retried. No state file, arrival watcher, polling loop, or separate timer is used.

## Remove the hooks

Remove only the entries added for this recipe, or omit `--settings` when the hook was enabled only for that launch. Remove `SHELLBOY_TERMINAL_INBOX` from the launch environment and restart the interactive session normally. Saved Asks and their settlements stay with Core.
