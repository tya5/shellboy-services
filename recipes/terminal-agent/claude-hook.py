"""Optional Claude Code hook: add SessionStart context."""
import json
import os
import sys


def main():
    name = os.environ.get("SHELLBOY_TERMINAL_INBOX", "")
    if not name:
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
    except (OSError, ValueError, TypeError, AttributeError):
        return


if __name__ == "__main__":
    main()
