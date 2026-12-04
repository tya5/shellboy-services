"""Optional Claude Code hook: add context or give a bounded inbox reminder."""
import json
import os
import subprocess
import sys


def main():
    name = os.environ.get("SHELLBOY_TERMINAL_INBOX", "").strip()
    if not name or name.startswith("-") or not name.isprintable():
        return
    try:
        event = json.load(sys.stdin)
        if not isinstance(event, dict):
            return
        kind = event.get("hook_event_name")
        if kind == "SessionStart":
            print(json.dumps({"hookSpecificOutput": {
                "hookEventName": "SessionStart",
                "additionalContext": "Use the terminal-agent skill when joining the "
                "Shellboy team. SHELLBOY_TERMINAL_INBOX selects your assigned inbox. "
                "Do not reply automatically.",
            }}))
        elif kind == "Stop" and event.get("stop_hook_active") is False:
            check = subprocess.run(
                ["shellboy", "message", "list", "--reply-state", "awaiting", "--to",
                 name, "--limit", "1"], stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=0.8,
                check=True,
            )
            result = json.loads(check.stdout)
            if result.get("ok") is True and result["result"]["items"]:
                print(json.dumps({"systemMessage": "Shellboy has an awaiting Ask in your "
                                  "assigned inbox. Check it manually when ready."}))
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, AttributeError):
        return


if __name__ == "__main__":
    main()
