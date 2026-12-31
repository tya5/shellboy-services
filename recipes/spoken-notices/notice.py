"""Resident spoken notices for a single Shellboy owner on macOS."""
import datetime as dt
import fcntl
import json
import os
from pathlib import Path
import plistlib
import subprocess
import sys
import time

PAGES = 10
PAUSE = 5
KINDS = {"human", "voice", "stopped"}
WORDS = {
    "ja": ("お知らせがあります。", "お知らせが{}件あります。",
           "お知らせです。{}から質問が1件あります。", "お知らせです。{}が終わりました。",
           "お知らせです。{}が止まっています。", "ある会話", "お知らせが{}件以上あります。"),
    "en": ("There is a notice.", "You have {} notices.",
           "There is a question from {}.", "Requested work in {} is done.",
           "Work in {} needs attention.", "a conversation", "You have at least {} notices."),
}


class ReadFailed(Exception):
    pass

def cli(*args):
    data = os.environ["SHELLBOY_DATA_DIR"]
    try:
        p = subprocess.run(["shellboy", "--data-dir", data, *args],
                           stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=20)
        reply = json.loads(p.stdout)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        raise ReadFailed from error
    if reply["ok"]:
        return reply["result"]
    code = reply["error"]["code"]
    if code == "thread_not_found" and args[:2] == ("thread", "get"):
        return {}
    if args[:2] == ("events", "wait") and "--change-cursor" in args and code == "cursor_expired":
        return {"status": "resync_required"}
    raise ReadFailed

def pages(*args):
    cursor, items = [], []
    for _ in range(PAGES):
        page = cli(*args, "--limit", "100", *cursor)
        items.extend(page["items"])
        if not page.get("next_cursor"):
            return items, True
        cursor = ["--cursor", page["next_cursor"]]
    return items, False

def open_notices():
    rows, complete = {}, set(KINDS)
    for kind, args in [(k, ("message", "list", "--awaiting", "--to", k)) for k in ("human", "voice")] + [
            ("stopped", ("thread", "list", "--archived", "exclude", "--state", state))
            for state in ("recovery_wait", "failed")]:
        items, done = pages(*args)
        if not done:
            complete.discard(kind)
        for row in items:
            tid = row["thread_id"]
            if kind != "stopped":
                rows[row["message_id"]] = kind, tid, True
                continue
            thread = cli("thread", "get", "--thread", tid)
            turn = (thread.get("activity") or {}).get("turn")
            if not thread.get("archived_at") and turn and turn["state"] in ("recovery_wait", "failed"):
                reason = json.loads(turn.get("recovery_reason") or "{}")
                usage_wait = turn["state"] == "recovery_wait" and "usage_limit" in reason.get("details", {})
                rows[turn["turn_id"]] = kind, tid, not usage_wait
    return rows, complete

def registry(*args):
    return plistlib.loads(subprocess.check_output(
        ["/usr/sbin/ioreg", "-a", "-r", *args, "-d", "1"], stderr=subprocess.DEVNULL, timeout=3))

def present(settings):
    now = dt.datetime.now().time()
    if settings["quiet"]:
        start, end = settings["quiet"]
        if (start <= now < end) if start < end else (now >= start or now < end):
            return False
    try:
        sessions = registry("-n", "Root")[0]["IOConsoleUsers"]
        idle = registry("-c", "IOHIDSystem")[0]["HIDIdleTime"]
        return 0 <= idle <= settings["idle_seconds"] * 10**9 and any(
            s["kCGSSessionUserIDKey"] == os.getuid() and s.get("kCGSSessionOnConsoleKey") is True
            and s.get("kCGSessionLoginDoneKey") is True and s.get("CGSSessionScreenIsLocked", False) is False
            for s in sessions)
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, IndexError) as error:
        raise ReadFailed from error

def read_json(path, limit):
    with path.open("rb") as f:
        data = f.read(limit + 1)
    if len(data) > limit:
        raise ValueError("file too large")
    return json.loads(data)

def mark(path, ids):
    tmp = path.with_suffix(".tmp")
    with tmp.open("w") as f:
        json.dump(ids, f, sort_keys=True)
        f.flush()
        os.fsync(f.fileno())
    tmp.replace(path)
    fd = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

def retained_marks(seen, latest, complete):
    journal = {i: k for i, k in seen.items() if k not in complete or i in latest}
    # Absence from the stopped filter is not terminal: the same Turn may
    # repark or its Thread may be unarchived. Look up absent IDs directly.
    absent = [i for i, k in seen.items() if k == "stopped" and i not in journal]
    for start in range(0, len(absent), 32):
        args = [a for i in absent[start:start + 32] for a in ("--turn", i)]
        for turn in cli("turn", "list", *args)["items"]:
            state, tid, ident = turn["state"], turn["thread_id"], turn["turn_id"]
            if state in ("completed", "stopped", "interrupted"):
                continue
            current = (cli("thread", "get", "--thread", tid).get("activity") or {}).get("turn")
            if current and current["turn_id"] == ident:
                journal[ident] = "stopped"
    return journal

def deliver(settings, path, seen, count_only):
    rows, complete = open_notices()
    enabled = set(settings["enabled"])
    candidates = {i: row for i, row in rows.items() if i not in seen and row[0] in enabled and row[2]}
    generic, count, human, voice, stopped, fallback, overflow = WORDS[settings["language"]]
    title = None
    if len(candidates) == 1 and not count_only and not settings["generic"]:
        kind, tid, _ = next(iter(candidates.values()))
        raw = cli("thread", "get", "--thread", tid).get("title") or ""
        title = " ".join("".join(c for c in raw if c.isprintable()).split())[:48] or fallback
    # Only a complete read can prove absence; no state changes on a broken walk.
    latest, complete = open_notices() if candidates else (rows, complete)
    live = {i: value for i, value in candidates.items() if latest.get(i) == value}
    journal = retained_marks(seen, latest, complete)
    if candidates and not present(settings):
        return False
    journal.update({i: row[0] for i, row in live.items()})
    if journal != seen:
        mark(path, journal)
        seen.clear()
        seen.update(journal)
    if not live:
        return True
    if enabled - complete:
        line = overflow.format(len(live)).replace("1 notices", "1 notice")
    elif count_only or len(candidates) > 1:
        line = count.format(len(live)).replace("1 notices", "1 notice") if len(live) == 1 else count.format(len(live))
    elif settings["generic"]:
        line = generic
    else:
        line = dict(human=human, voice=voice, stopped=stopped)[kind].format(title)
    try:
        subprocess.run(settings["speak"], input=(line + "\n").encode(), check=True, timeout=30,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError):
        print("spoken-notices: speak command failed; notice not retried", file=sys.stderr, flush=True)
    return True

def watch(settings, path, seen):
    cursor, was_near, failing = None, False, False
    while True:
        try:
            args = ["--change-cursor", cursor, "--timeout-ms", "5000"] if cursor else []
            event = cli("events", "wait", *args)
            if event["status"] == "resync_required":
                cursor = None
            else:
                cursor = event["change_cursor"]
                near = present(settings)
                if near and (not was_near or event["status"] != "timeout"):
                    near = deliver(settings, path, seen, not was_near)
                was_near, failing = near, False
        except (ReadFailed, ValueError, TypeError, KeyError, AttributeError):
            cursor = None
            if not failing:
                print("spoken-notices: read failed; will retry", file=sys.stderr, flush=True)
            failing = True
        time.sleep(PAUSE)

def main():
    os.umask(0o077)
    if not Path(os.environ["SHELLBOY_DATA_DIR"]).is_absolute():
        raise ValueError("owner must provide an absolute data directory")
    settings = dict(language="ja", idle_seconds=300, generic=False, quiet=[], enabled=sorted(KINDS))
    supplied = read_json(Path("settings.json"), 8192)
    if supplied.keys() - (settings.keys() | {"speak"}):
        raise ValueError("unknown setting")
    settings.update(supplied)
    speak = settings["speak"]
    if (settings["language"] not in WORDS or type(settings["generic"]) is not bool
            or not 1 <= settings["idle_seconds"] <= 86400 or not set(settings["enabled"]) <= KINDS
            or not isinstance(speak, list) or not all(isinstance(s, str) for s in speak)
            or not speak or not Path(speak[0]).is_absolute()):
        raise ValueError("invalid settings")
    quiet = [dt.time.fromisoformat(t) for t in settings["quiet"]]
    if quiet and (len(quiet) != 2 or quiet[0] == quiet[1] or any(t.tzinfo for t in quiet)):
        raise ValueError("invalid quiet hours")
    settings["quiet"] = quiet
    path = Path("marked.json")
    with open("watch.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        seen = json.loads(path.read_bytes()) if path.exists() else {}
        if not isinstance(seen, dict) or not set(seen.values()) <= KINDS:
            raise ValueError("invalid journal")
        watch(settings, path, seen)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
        sys.exit("spoken-notices: stopped; check owner, settings, and ID journal")
