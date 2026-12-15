"""Deterministic ACP v2 peer; no native tools or network."""
import json
import sys


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def update(kind, **fields):
    emit(method="session/update", params={"sessionId": "fixture", "update": {
        "sessionUpdate": kind, **fields,
    }})


serial = 0
for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    request = frame.get("id")
    if method == "initialize":
        assert frame["params"]["protocolVersion"] == 2
        emit(id=request, result={"protocolVersion": 2, "capabilities": {}})
    elif method in ("session/new", "session/resume"):
        if method == "session/resume":
            assert frame["params"]["sessionId"] == "fixture"
            update("state_update", state="idle")
        emit(id=request, result={"sessionId": "fixture"})
    elif method == "session/prompt":
        serial += 1
        message = f"input-{serial}"
        update("user_message", messageId=message)
        if serial == 2:
            emit(id=request, result={"messageId": message})
        update("state_update", state="running")
        update("agent_message", messageId=f"answer-{serial}", content=[{
            "type": "text", "text": f"prompted-{serial}",
        }])
        update("state_update", state="idle", stopReason="end_turn")
        if serial == 1:
            emit(id=request, result={"messageId": message})
            update("state_update", state="running")
            update("agent_message", messageId="uncalled", content=[{
                "type": "text", "text": "not a Turn update",
            }])
            update("state_update", state="idle", stopReason="end_turn")
    else:
        raise AssertionError(method)
