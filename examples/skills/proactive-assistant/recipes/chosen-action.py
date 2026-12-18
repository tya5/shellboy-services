#!/usr/bin/env python3
"""Decide whether a typed choice may be executed now, from saved facts only. Read-only; no state of its own.

  chosen-action.py THREAD_ID ASK_ID

Authorization: the Ask must be replied with action accept and an offered number. Anything else authorizes nothing.
Evidence: shell executions in this Thread whose command contains the tag `proactive-ask:ASK_ID` (the action's own
command ends with `# proactive-ask:ASK_ID`). The latest execution decides, and only `ready` allows a first run:
  ready        no execution carries the tag      -> execute once, with the tag
  in-progress  starting, running or stopping     -> wait for that execution; do not start another
  succeeded    exited with code 0                -> report; never run again
  failed       exited with a nonzero code        -> report; a new run needs a new proposal
  unknown      stopped or ended without an exit  -> reconcile (shell read, check the target); do not run again
"""
import json, re, subprocess, sys


def cli(*args):
    reply = json.loads(subprocess.run(["shellboy", *args], capture_output=True, text=True, check=True).stdout)
    if not reply.get("ok"):
        raise SystemExit(f"shellboy {' '.join(args)}: {reply.get('error')}")
    return reply["result"]


def executions(thread, tag):
    cursor = None
    while True:
        args = ["shell", "list", "--thread", thread, "--command-contains", tag]
        if cursor:
            args += ["--cursor", cursor]
        page = cli(*args)
        yield from page["items"]
        cursor = page.get("next_cursor")
        if not cursor:
            return


def verdict(thread, ask):
    got = cli("message", "get", "--message", ask)
    reply, schema = got.get("reply") or {}, got.get("answer_schema")
    choice = (reply.get("answer") or {}).get("choice")
    try:
        offered = {e["const"]: e["title"] for e in schema["properties"]["choice"]["oneOf"] if e["const"] != "none"}
    except (TypeError, KeyError):
        return {"ask": ask, "authorized": False, "why": "no typed choice schema"}
    if not (reply.get("state") == "replied" and reply.get("action") == "accept" and choice in offered):
        return {"ask": ask, "authorized": False, "why": f"reply state {reply.get('state')}, action {reply.get('action')}, choice {choice}: authorizes nothing"}
    key = (re.search(r"\[key: ([^\]]+)\]", offered[choice]) or [None, None])[1]
    runs = sorted(executions(thread, f"proactive-ask:{ask}"), key=lambda e: e.get("started_at") or "")
    last = runs[-1] if runs else None
    if last is None:
        status = "ready"
    elif last["state"] in ("starting", "running", "stopping"):
        status = "in-progress"
    elif last["state"] == "exited" and last.get("exit_code") == 0:
        status = "succeeded"
    elif last["state"] == "exited":
        status = "failed"
    else:
        status = "unknown"
    return {"ask": ask, "authorized": True, "choice": choice, "title": offered[choice], "key": key, "status": status,
            "executions": [{k: e.get(k) for k in ("execution_id", "state", "exit_code", "started_at", "ended_at")} for e in runs]}


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    print(json.dumps(verdict(sys.argv[1], sys.argv[2])))
