#!/usr/bin/env python3
"""Forward to a disposable Core and withhold one acknowledged append reply."""
import json
import os
from pathlib import Path
import subprocess
import sys


def proxy(core, root):
    pulled = False
    for line in sys.stdin.buffer:
        request = json.loads(line)
        command = request["command"]
        if command == "agent.turn.wait" and "attempt_id" not in request["args"] and pulled:
            # The coordinator cannot reach its terminal edge until Core has answered the write.
            with (root / "append-ready").open("rb", buffering=0) as ready:
                assert ready.readline() == b"committed\n"
            (root / "pull-fault").touch()
            print("{", flush=True)
            return
        if command == "agent.turn.append":
            with (root / "appends").open("a") as audit:
                audit.write(request["operation_id"] + "\n")
        result = subprocess.run([core, "handler", "connect"], input=line,
                                capture_output=True, timeout=10, check=True)
        reply = json.loads(result.stdout)
        if command == "agent.turn.append":
            assert reply["ok"], reply
            assert reply["operation_id"].partition(":")[2] == request["operation_id"], reply
            (root / "relay-pid").write_text(str(os.getpid()))
            with (root / "append-ready").open("wb", buffering=0) as ready:
                ready.write(b"committed\n")
            # Never answer the write. EOF is allowed only when Services closes our pipe.
            assert sys.stdin.buffer.read() == b""
            return
        if command == "agent.turn.wait" and "attempt_id" not in request["args"]:
            pulled = reply.get("result", {}).get("kind") == "turn"
        sys.stdout.buffer.write(result.stdout)
        sys.stdout.buffer.flush()


if __name__ == "__main__":
    assert sys.argv[1:] == ["handler", "connect"]
    proxy(os.environ["SHELLBOY_FIXTURE_CORE"], Path(os.environ["SHELLBOY_FIXTURE_ROOT"]))
