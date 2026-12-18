#!/usr/bin/env python3
"""Read this Thread's proactive-assistant proposals from saved typed Ask facts. Read-only; no state of its own.

  proposal-history.py THREAD_ID                  one JSON line per proposal key
  proposal-history.py THREAD_ID --candidate KEY  print suppress or eligible for a key about to be proposed

A proposal key is `topic/object@version` and is written in each option title as `[key: topic/object@version]`.
Classes: accepted (the number the person chose), declined (typed decline), none (the person chose none),
open (still unanswered), withdrawn, ignored, not-chosen (offered in a batch where another number was chosen),
unknown (a reply that cannot be read). Only accepted, declined, none and open suppress a re-offer.
"""
import json, re, subprocess, sys

PREFIX = "Proactive assistant proposals:"
STATES = ("awaiting", "replied", "withdrawn", "ignored")


def cli(*args):
    out = subprocess.run(["shellboy", *args], capture_output=True, text=True, check=True).stdout
    reply = json.loads(out)
    if not reply.get("ok"):
        raise SystemExit(f"shellboy {' '.join(args)}: {reply.get('error')}")
    return reply["result"]


def asks(thread, state):
    cursor = None
    while True:
        args = ["message", "list", "--asked-by-thread", thread, "--to", "human", "--reply-state", state]
        if cursor:
            args += ["--cursor", cursor]
        page = cli(*args)
        yield from page["items"]
        cursor = page.get("next_cursor")
        if not cursor:
            return


def options(schema):
    one_of = schema["properties"]["choice"]["oneOf"]
    return {entry["const"]: (re.search(r"\[key: ([^\]]+)\]", entry["title"]) or [None, None])[1] for entry in one_of if entry["const"] != "none"}


def classify(ask):
    # The saved schema and reply come from `message get`, as the rest of this example reads them.
    got = cli("message", "get", "--message", ask["message_id"])
    schema, reply = got.get("answer_schema"), got.get("reply") or {}
    try:
        offered = options(schema)
    except (TypeError, KeyError):
        return []
    state = reply.get("state")
    if state == "replied" and reply.get("action") == "decline":
        return [(key, "declined") for key in offered.values() if key]
    if state == "replied" and reply.get("action") == "accept":
        choice = (reply.get("answer") or {}).get("choice")
        if choice == "none":
            return [(key, "none") for key in offered.values() if key]
        if choice in offered:
            return [(key, "accepted" if number == choice else "not-chosen") for number, key in offered.items() if key]
        return [(key, "unknown") for key in offered.values() if key]
    if state == "pending":
        return [(key, "open") for key in offered.values() if key]
    if state == "cancelled":
        return [(key, "withdrawn") for key in offered.values() if key]
    if state == "ignored":
        return [(key, "ignored") for key in offered.values() if key]
    return [(key, "unknown") for key in offered.values() if key]


def history(thread):
    latest = {}
    for state in STATES:
        for ask in asks(thread, state):
            if not (ask.get("excerpt") or "").startswith(PREFIX):
                continue
            for key, cls in classify(ask):
                if key not in latest or ask["created_at"] > latest[key]["at"]:
                    latest[key] = {"key": key, "class": cls, "ask": ask["message_id"], "at": ask["created_at"]}
    return sorted(latest.values(), key=lambda row: row["key"])


def candidate(rows, key):
    topic, _, version = key.rpartition("@")
    for row in rows:
        if row["key"] == key and row["class"] in ("accepted", "declined", "none", "open"):
            return "suppress", f"{row['class']} in Ask {row['ask']}"
        if row["key"] == key and row["class"] == "unknown":
            return "suppress", f"an unreadable reply in Ask {row['ask']} is unknown, not a decline"
    older = [row for row in rows if row["key"].rpartition("@")[0] == topic and row["key"] != key and row["class"] in ("declined", "none")]
    if older:
        return "eligible", f"new fact: {older[0]['key']} was {older[0]['class']}, this is version {version}"
    return "eligible", "no suppressing record"


if __name__ == "__main__":
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    rows = history(sys.argv[1])
    if len(sys.argv) == 4 and sys.argv[2] == "--candidate":
        verdict, why = candidate(rows, sys.argv[3])
        print(json.dumps({"key": sys.argv[3], "verdict": verdict, "why": why}))
    else:
        for row in rows:
            print(json.dumps(row))
