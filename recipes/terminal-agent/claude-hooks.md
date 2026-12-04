# Optional Claude Code hooks

Start with the manual [skill](SKILL.md). These project-local hooks are opt-in and for trusted projects only. They use Python 3, the local `shellboy` CLI on `PATH`, and a recipient name explicitly assigned by the person. Launch interactive Claude Code from the normally configured terminal with that name in the environment:

```sh
export SHELLBOY_TERMINAL_INBOX='YOUR_ASSIGNED_NAME'
claude
```

Merge these entries into the project's `.claude/settings.local.json` `hooks` object. Replace `/absolute/path/to/claude-hook.py` with the trusted recipe script's actual absolute path. Preserve existing hooks and review what will run before enabling it. [Claude Code hooks reference](https://code.claude.com/docs/en/hooks).

```json
{
  "hooks": {
    "SessionStart": [{"hooks": [{"type": "command", "command": "python3 '/absolute/path/to/claude-hook.py'", "timeout": 2}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "python3 '/absolute/path/to/claude-hook.py'", "timeout": 2}]}]
  }
}
```

SessionStart provides instructions, not inbox contents. Stop is advisory: skip if `stop_hook_active` is not explicitly false, otherwise do at most one short read-only check. Never return a blocking decision or ask Claude to continue automatically. If a duty is visible, emit only a generic reminder to the person; no message body, ID, or credential is passed into hook output. If Core is slow, absent, or refuses, continue without a reminder; that does not mean the inbox is empty. A hidden or absent reminder never substitutes for manually checking the named inbox.

## Remove the hooks

Remove only the SessionStart and Stop entries added for this recipe from `.claude/settings.local.json`, preserving other hooks. Unset `SHELLBOY_TERMINAL_INBOX` in the launch terminal and start a new interactive session to confirm the recipe no longer adds context or reminders.
