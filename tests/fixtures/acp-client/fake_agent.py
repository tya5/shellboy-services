"""Scripted ACP v1 stdio peer. No tools, subprocesses, credentials or network."""

import json
import os
from pathlib import Path
import sys

SCRIPT_ENV = "SHELLBOY_FAKE_ACP_SCRIPT"
THREAD_ENV = "SHELLBOY_THREAD_ID"
AUDIT_ENV = "SHELLBOY_FAKE_ACP_AUDIT"
MODELS = {"fake-small": "Fake Small", "fake-large": "Fake Large"}
UPDATE_KINDS = {"agent_message_chunk", "user_message_chunk", "tool_call", "tool_call_update", "plan"}


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def result(request, **value):
    emit(id=request, result=value)


def error(request, code, message):
    emit(id=request, error={"code": code, "message": message})


def update(session, content):
    emit(method="session/update", params={"sessionId": session, "update": content})


def burst(session, count, kind="agent_message_chunk"):
    for _ in range(count):
        update(session, {"sessionUpdate": kind, "content": {
            "type": "text", "text": "x" * 8192,
        }})


def options(model):
    return [{
        "id": "model", "name": "Model", "category": "model", "type": "select",
        "currentValue": model,
        "options": [{"value": key, "name": label} for key, label in MODELS.items()],
    }]


def read_script(path):
    script = json.loads(Path(path).read_text(encoding="utf-8"))
    for content in script.get("replay", []):
        if content["sessionUpdate"] not in UPDATE_KINDS:
            raise ValueError("unknown replay update")
    for steps in script["prompts"].values():
        for index, step in enumerate(steps):
            if len(step) != 1:
                raise ValueError("a step must have exactly one action")
            if "update" in step and step["update"]["sessionUpdate"] in UPDATE_KINDS:
                continue
            if "burst" in step and type(step["burst"]) is int and 1 <= step["burst"] <= 128:
                continue
            if step == {"thread_identity": True} or "permission" in step:
                continue
            if step in ({"quiet": True}, {"exit": True}) and index == len(steps) - 1:
                continue
            raise ValueError("unknown step or nonfinal terminal step")
    return script


class Agent:
    def __init__(self, script):
        self.script = script
        self.sessions = {}
        self.efforts = {}
        self.withdrawn_default = set()
        self.active = {}
        self.permissions = {}
        self.serial = 0
        self.initialized = False
        self.lifetime = None

    def declarations(self, session):
        values = options(self.sessions[session])
        if session in self.withdrawn_default:
            values[0]["options"] = [item for item in values[0]["options"] if item["value"] != "fake-small"]
        if self.script.get("selectionWitness"):
            values.append({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                           "currentValue": self.efforts.get(session, "low"),
                           "options": [{"value": key, "name": key} for key in ("low", "high")]})
        return values

    def advance(self, session):
        request, steps = self.active[session]
        for step in steps:
            if "update" in step:
                update(session, step["update"])
            elif "thread_identity" in step:
                update(session, {"sessionUpdate": "agent_message_chunk", "content": {
                    "type": "text", "text": os.environ.get(THREAD_ENV, ""),
                }})
            elif "burst" in step:
                burst(session, step["burst"])
            elif "permission" in step:
                self.serial += 1
                permission_id = f"fake-permission-{self.serial}"
                permission = step["permission"]
                self.permissions[permission_id] = (session, {opt["optionId"] for opt in permission["options"]})
                audit({"permission_requested": permission_id})
                emit(id=permission_id, method="session/request_permission", params={
                    **permission, "sessionId": session,
                })
                return
            elif "exit" in step:
                sys.exit(37)
            else:  # quiet: leave the prompt pending while stdin continues to be serviced
                if (path := self.script.get("lifetimeWitness")) and self.lifetime is None:
                    self.lifetime = open(path, "wb", buffering=0)
                if path := self.script.get("quietWitness"):
                    with open(path, "w", encoding="ascii") as stream:
                        print(request, file=stream)
                return
        del self.active[session]
        if self.script.get("changeSelection") and not getattr(self, "selection_changed", False):
            self.selection_changed = True
            self.sessions[session] = "fake-small"
            update(session, {"sessionUpdate": "config_option_update", "configOptions": self.declarations(session)})
        if self.script.get("withdrawDefault"):
            self.withdrawn_default.add(session)
            update(session, {"sessionUpdate": "config_option_update", "configOptions": self.declarations(session)})
        result(request, stopReason="end_turn")

    def cancel(self, session):
        active = self.active.pop(session, None)
        if active is not None:
            for key, (pending, _) in list(self.permissions.items()):
                if session == pending:
                    del self.permissions[key]
            if self.script.get("observeCancel"):
                update(session, {"sessionUpdate": "agent_message_chunk", "content": {
                    "type": "text", "text": "late after cancel",
                }})
                error(-1, -32603, "Not the active prompt")
            if gate := self.script.get("cancelGate"):
                with open(gate["seen"], "w", encoding="ascii") as stream:
                    print(active[0], file=stream)
                with open(gate["release"], encoding="ascii") as stream:
                    if stream.readline() != "settle\n":
                        raise RuntimeError("Fixture cancellation gate closed")
            result(active[0], stopReason="cancelled")
            if self.script.get("observeCancel"):
                print("prompt cancellation answered", file=sys.stderr, flush=True)

    def permission_reply(self, frame):
        permission = self.permissions.pop(frame.get("id"), None)
        if permission is None:
            return  # includes late replies after cancellation
        session, allowed = permission
        outcome = frame.get("result", {}).get("outcome", {})
        if outcome.get("outcome") == "selected" and outcome.get("optionId") in allowed:
            self.advance(session)
        elif outcome.get("outcome") == "cancelled":
            audit({"permission_refused": frame["id"]})
            self.cancel(session)
        else:
            request, _ = self.active.pop(session)
            error(request, -32603, "Permission request failed")

    def handle(self, frame):
        method = frame.get("method")
        request = frame.get("id")
        params = frame.get("params", {})
        session = params.get("sessionId")
        if method is None:
            self.permission_reply(frame)
        elif method == "session/cancel":
            self.cancel(session)
        elif "id" not in frame:
            return
        elif method == "initialize":
            if self.script.get("quietInitialize") is True:
                print("initialize received", file=sys.stderr, flush=True)
                return
            self.initialized = True
            result(request, protocolVersion=1, agentCapabilities={"loadSession": self.script.get("loadSession", True), "sessionCapabilities": {"delete": {}}},
                   agentInfo={"name": "shellboy-fake-agent", "version": "1"}, authMethods=[])
            if "exitAfterInitialize" in self.script:
                sys.exit(self.script["exitAfterInitialize"])
        elif not self.initialized:
            error(request, -32600, "Initialize first")
        elif method == "session/new":
            self.serial += 1
            session = "s" * (900 * 1024) if self.script.get("blockCleanupWrite") else f"fake-session-{self.serial}"
            self.sessions[session] = "fake-small"
            result(request, sessionId=session, configOptions=self.declarations(session))
            if self.script.get("blockCleanupWrite"):
                audit({"catalog_sent_and_stdin_not_read": True})
                import threading
                threading.Event().wait()
            if self.script.get("burstAfterNew") is True:
                burst(session, 128, "user_message_chunk")
        elif method == "session/delete":
            if session not in self.sessions or session in self.active:
                error(request, -32602, "Unknown or busy session")
            else:
                del self.sessions[session]
                if self.script.get("stallCleanup"):
                    audit({"cleanup_reply_withheld": True})
                else:
                    result(request)
        elif method == "session/load":
            audit({"load_session": session, "thread": os.environ.get(THREAD_ENV)})
            if not session or (session not in self.sessions and session != self.script.get("savedSessionId")):
                error(request, -32602, "Unknown saved session")
            elif session in self.active:
                error(request, -32602, "Session has an active prompt")
            else:
                self.sessions.setdefault(session, "fake-small")
                for content in self.script.get("replay", []):
                    update(session, content)
                result(request, configOptions=self.declarations(session))
        elif method == "session/set_config_option":
            config = params.get("configId")
            value = params.get("value")
            offered = session in self.sessions and any(
                declaration["id"] == config and any(item["value"] == value for item in declaration["options"])
                for declaration in self.declarations(session)
            )
            if not offered:
                error(request, -32602, "Unknown session or option")
            elif session in self.active:
                error(request, -32602, "Session has an active prompt")
            elif config == "model" and value == "fake-large" and self.script.get("refuseSelection"):
                error(request, -32602, "Selection refused")
            elif config == "model" and value == "fake-large" and self.script.get("substituteSelection"):
                result(request, configOptions=self.declarations(session))
            else:
                if config == "model":
                    self.sessions[session] = value
                else:
                    self.efforts[session] = value
                if config == "effort" and value == "high" and self.script.get("invalidateModelOnEffort"):
                    self.sessions[session] = "fake-small"
                if self.script.get("selectionWitness"):
                    # Exercise a run of ordinary ordered notifications before the reply.
                    for _ in range(257):
                        update(session, {"sessionUpdate": "config_option_update", "configOptions": self.declarations(session)})
                if config == "effort" and value == "high" and self.script.get("invalidateAfterOptionReply"):
                    confirmed = self.declarations(session)
                    self.sessions[session] = "fake-small"
                    # Put both ordered frames in one pipe write so the witness
                    # does not depend on scheduling between reply and update.
                    reply = {"jsonrpc": "2.0", "id": request, "result": {"configOptions": confirmed}}
                    changed = {"jsonrpc": "2.0", "method": "session/update", "params": {
                        "sessionId": session, "update": {"sessionUpdate": "config_option_update",
                                                         "configOptions": self.declarations(session)},
                    }}
                    sys.stdout.write("".join(json.dumps(frame, separators=(",", ":")) + "\n" for frame in (reply, changed)))
                    sys.stdout.flush()
                else:
                    result(request, configOptions=self.declarations(session))
        elif method == "session/prompt":
            if session not in self.sessions or session in self.active:
                error(request, -32602, "Unknown or busy session")
                return
            blocks = params.get("prompt", [])
            if any(block.get("type") != "text" for block in blocks):
                error(request, -32602, "Expected text prompt")
                return
            text = "".join(block["text"] for block in blocks)
            is_reminder = any(
                part.startswith("Shellboy event v1: ")
                and json.loads(part.removeprefix("Shellboy event v1: ")).get("kind") == "reply_reminder"
                for part in text.split("\n\n")
            ) if self.script.get("replyReminderGate") else False
            if is_reminder:
                with open(self.script["replyReminderGate"], "rb", buffering=0) as gate:
                    assert gate.readline() == b"settle\n"
                text = "identity"
            if self.script.get("matchPromptParagraph"):
                text = next((part for part in reversed(text.split("\n\n"))
                             if part in self.script["prompts"]), "")
            steps = self.script["prompts"].get(text)
            if self.script.get("selectionWitness"):
                audit({"prompt": text, "model": self.sessions[session], "effort": self.efforts.get(session, "low")})
                steps = [{"thread_identity": True}]
            if steps is None:

                error(request, -32602, "No script for prompt")
                return
            self.active[session] = (request, iter(steps))
            self.advance(session)
            if self.script.get("exitAfterPrompt") == text:
                audit({"exit_after_prompt": text})
                sys.exit(0)
        else:
            error(request, -32601, "Unknown method")


def audit(entry):
    if path := os.environ.get(AUDIT_ENV):
        with open(path, "a", encoding="utf-8") as stream:
            print(json.dumps(entry), file=stream)


if __name__ == "__main__":
    script = read_script(os.environ[SCRIPT_ENV])
    agent = Agent(script)
    for line in sys.stdin.buffer:
        try:
            frame = json.loads(line)
        except ValueError:
            error(None, -32700, "Invalid JSON")
            continue
        audit({"method": frame.get("method")})
        agent.handle(frame)
    audit({"eof": True})
    sys.exit(script.get("exitCode", 0))
