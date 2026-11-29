#!/usr/bin/env python3
"""Run the polling trigger against fixtures without an owner or network."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

source = Path(__file__).resolve().with_name("fake-source.sh")
trigger = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory(prefix="mail-sorting-fixture-") as temp:
    root = Path(temp)
    polls = root / "polls"
    messages = root / "messages"
    cursor = root / "cursor.json"
    sink = root / "fake-shellboy"
    sink.write_text('''#!/bin/sh
set -eu
[ "$1 $2 $3" = 'message send --data-dir' ]
[ "$4" = "$MAIL_FIXTURE_DATA" ]
[ "$5 $6 $7" = '--thread fixture-mail-thread --text-stdin' ]
cat >> "$MAIL_FIXTURE_MESSAGES"
printf '\\n' >> "$MAIL_FIXTURE_MESSAGES"
''')
    sink.chmod(0o700)
    env = dict(os.environ, MAIL_FIXTURE_POLLS=str(polls),
               MAIL_FIXTURE_MESSAGES=str(messages), MAIL_FIXTURE_DATA=str(root / "data"))
    with subprocess.Popen([
        trigger, "--interval-seconds", "1", "--source", source,
        "--thread", "fixture-mail-thread", "--data-dir", env["MAIL_FIXTURE_DATA"],
        "--shellboy", sink, "--cursor", cursor,
    ], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as proc:
        try:
            deadline = time.monotonic() + 10
            # The third invocation proves the second poll finished.
            while not polls.exists() or polls.read_text().count("poll\n") < 3:
                if proc.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError("trigger did not complete two fixture polls")
                time.sleep(0.05)
            text = messages.read_text()
            assert text.count("New event:") == 1, text
            assert "Mail review: fixture message" in text
            assert "Source: imap://mail.example.invalid/INBOX/;UIDVALIDITY=1/;UID=42" in text
            assert json.loads(cursor.read_text()) == {"delivered": ["fake-inbox:1:42"]}
        finally:
            if proc.poll() is None:
                proc.terminate()
            try:
                _, errors = proc.communicate(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.communicate()
                raise
            assert not errors, errors.decode(errors="replace")
print("fake mail: one delivery across repeated polls; cursor retained the event ID; stopped")
