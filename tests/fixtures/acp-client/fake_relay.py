"""Offline transport peer: the Python executable treats `handler` as this script."""
import json
import sys

assert sys.argv[1:] == ["connect"]
paths = {
    "first": r"C:\Program Files\Agent Workspace\team & notes",
    "second": r"\\server\share\Work Space\notes",
}
for line in sys.stdin.buffer:
    assert line.endswith(b"\n") and not line.endswith(b"\r\n")
    request = json.loads(line)
    assert request["command"] == "agent.turn.wait"
    assert request["protocol_version"] == 100
    assert request["args"] == {"handler": {"connection": "fixture", "token": "fixture-key"}}
    operation = request["operation_id"]
    result = {
        "kind": "turn",
        "attempt_id": "attempt",
        "thread_id": "thread",
        "run_id": "run",
        "turn_id": "turn",
        "cwd": paths.pop(operation),
        "input": [],
        "attachments": [],
    }
    reply = {"ok": True, "operation_id": operation, "protocol_version": 100, "result": result}
    sys.stdout.buffer.write(json.dumps(reply).encode("utf-8") + b"\r\n")
    sys.stdout.buffer.flush()
assert not paths
