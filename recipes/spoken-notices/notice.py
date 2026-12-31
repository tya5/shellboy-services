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
import uuid

LIMIT = 100_000
KINDS = {"human", "voice", "stopped"}
WORDS = {
    "ja": ("お知らせがあります。", "お知らせが{}件あります。",
           "お知らせです。{}から質問が1件あります。", "お知らせです。{}が終わりました。",
           "お知らせです。{}が止まっています。", "ある会話"),
    "en": ("There is a notice.", "You have {} notices.",
           "There is a question from {}.", "Requested work in {} is done.",
           "Work in {} needs attention.", "a conversation"),
}


class OwnerUnavailable(Exception):
    pass


def cli(*args):
    data = os.environ["SHELLBOY_DATA_DIR"]
    if not Path(data).is_absolute():
        raise ValueError("owner must provide an absolute data directory")
    p = subprocess.run(["shellboy", "--data-dir", data, *args],
                       stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=20)
    reply = json.loads(p.stdout)
    if reply["ok"]:
        return reply["result"]
    code = reply["error"]["code"]
    if code == "app_not_running":
        raise OwnerUnavailable
    if code == "thread_not_found" and args[:2] == ("thread", "get"):
        return {}
    if args[:2] == ("events", "wait") and "--change-cursor" in args and code == "cursor_expired":
        return {"status": "resync_required"}
    raise ValueError("owner refused read")


def pages(*args):
    cursor = []
    while True:
        page = cli(*args, "--limit", "100", *cursor)
        yield from page["items"]
        if not page.get("next_cursor"):
            return
        cursor = ["--cursor", page["next_cursor"]]


def open_notices(enabled, seen):
    rows = {}
    for recipient in ("human", "voice"):
        if recipient in enabled:
            for row in pages("message", "list", "--awaiting", "--to", recipient):
                if row["message_id"] not in seen:
                    rows[row["message_id"]] = (recipient, row["thread_id"])
    if "stopped" in enabled:
        for state in ("recovery_wait", "failed"):
            for row in pages("thread", "list", "--archived", "include", "--state", state):
                tid = row["thread_id"]
                turn = (cli("thread", "get", "--thread", tid).get("activity") or {}).get("turn")
                if turn and turn["state"] == state and turn["turn_id"] not in seen:
                    rows[turn["turn_id"]] = ("stopped", tid)
    return rows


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
    except (OSError, subprocess.SubprocessError, ValueError, TypeError, KeyError, IndexError):
        return False


def read_json(path, limit):
    with path.open("rb") as f:
        data = f.read(limit + 1)
    if len(data) > limit:
        raise ValueError("file too large")
    return json.loads(data)


def mark(path, ids):
    if len(ids) > LIMIT or any(str(uuid.UUID(i)) != i for i in ids):
        raise ValueError("notice ID journal is full or invalid")
    tmp = path.with_suffix(".tmp")
    with tmp.open("w") as f:
        json.dump(sorted(ids), f)
        f.flush()
        os.fsync(f.fileno())
    tmp.replace(path)
    fd = os.open(path.parent, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def deliver(settings, path, seen, count_only):
    rows = open_notices(settings["enabled"], seen)
    if not rows:
        return True
    generic, count, human, voice, stopped, fallback = WORDS[settings["language"]]
    title = None
    if len(rows) == 1 and not count_only and not settings["generic"]:
        kind, tid = next(iter(rows.values()))
        raw = cli("thread", "get", "--thread", tid).get("title") or ""
        title = " ".join("".join(c for c in raw if c.isprintable()).split())[:48] or fallback
    if not present(settings):
        return False
    # A second read drops closed notices and does not introduce unreviewed titles.
    latest = open_notices(settings["enabled"], seen)
    live = {i: value for i, value in rows.items() if latest.get(i) == value}
    if not live:
        return True
    if count_only or len(rows) > 1:
        line = count.format(len(live)) if len(live) != 1 else count.format(1).replace("1 notices", "1 notice")
    elif settings["generic"]:
        line = generic
    else:
        line = dict(human=human, voice=voice, stopped=stopped)[kind].format(title)
    mark(path, seen | live.keys())
    seen.update(live)
    try:
        subprocess.run(settings["speak"], input=(line + "\n").encode(), check=True, timeout=30,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError):
        print("spoken-notices: speak command failed; notice not retried", file=sys.stderr, flush=True)
    return True


def watch(settings, path, seen):
    cursor, was_near = None, False
    while True:
        try:
            args = ["--change-cursor", cursor, "--timeout-ms", "5000"] if cursor else []
            event = cli("events", "wait", *args)
            cursor = event.get("change_cursor")
            near = present(settings)
            if near and (not was_near or event["status"] != "timeout"):
                near = deliver(settings, path, seen, not was_near)
            was_near = near
        except OwnerUnavailable:
            cursor = None
            time.sleep(5)


def main():
    os.umask(0o077)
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
        seen = set(read_json(path, LIMIT * 40)) if path.exists() else set()
        watch(settings, path, seen)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
        sys.exit("spoken-notices: stopped; check owner, settings, and ID journal")
