"""Scripted ACP v1 stdio peer. Only the inherited-stdout witness uses a local subprocess and loopback gate."""

import json
import os
from pathlib import Path
import sys
import time
import uuid

SCRIPT_ENV = "SHELLBOY_FAKE_ACP_SCRIPT"
THREAD_ENV = "SHELLBOY_THREAD_ID"
UNFINISHED_STOPS = {"max_tokens", "max_turn_requests", "refusal"}
AUDIT_ENV = "SHELLBOY_FAKE_ACP_AUDIT"
MODELS = {"fake-small": "Fake Small", "fake-large": "Fake Large"}
UPDATE_KINDS = {"agent_message_chunk", "user_message_chunk", "tool_call", "tool_call_update", "plan", "usage_update",
                "async_task_spawned", "async_task_state_update"}


def emit(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def result(request, **value):
    emit(id=request, result=value)


def error(request, code, message, data=None):
    body = {"code": code, "message": message}
    if data is not None:
        body["data"] = data
    emit(id=request, error=body)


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


def wants_session_state(params):
    wanted = params.get("_meta", {}).get("claudeCode", {}).get("emitRawSDKMessages", [])
    return {"type": "system", "subtype": "session_state_changed"} in wanted


def known_notice(step):
    return (set(step) == {"update"} and step["update"]["sessionUpdate"] in UPDATE_KINDS
            or set(step) == {"sdk_message"})


def read_script(path):
    script = json.loads(Path(path).read_text(encoding="utf-8"))
    for content in script.get("replay", []):
        if content["sessionUpdate"] not in UPDATE_KINDS:
            raise ValueError("unknown replay update")
    for steps in script["prompts"].values():
        for index, step in enumerate(steps):
            if len(step) != 1:
                raise ValueError("a step must have exactly one action")
            if known_notice(step):
                continue
            if "burst" in step and type(step["burst"]) is int and 1 <= step["burst"] <= 128:
                continue
            if step == {"thread_identity": True} or "permission" in step:
                continue
            if "finish_usage" in step and index == len(steps) - 1:
                continue
            if step.get("stop_reason") in UNFINISHED_STOPS and index == len(steps) - 1:
                continue
            if step in ({"quiet": True}, {"exit": True}) and index == len(steps) - 1:
                continue
            if "prompt_error" in step and index == len(steps) - 1:
                continue
            raise ValueError("unknown step or nonfinal terminal step")
    for steps in script.get("afterPrompt", {}).values():
        for step in steps:
            if not (known_notice(step) or set(step) == {"permission"}):
                raise ValueError("unknown afterPrompt step")
    return script


class Agent:
    def hold_stdout(self, port):
        import subprocess
        # The descendant inherits stdout and releases it only when the test closes the gate.
        subprocess.Popen([sys.executable, "-c",
            "import socket, sys; s = socket.create_connection(('127.0.0.1', int(sys.argv[1])), 20); s.settimeout(25); s.recv(1)",
            str(port)], stdin=subprocess.DEVNULL, stdout=sys.stdout)

    def split_terminal(self, request, stop_reason, usage):
        import subprocess
        usage["_meta"] = {"fixturePadding": "x" * (16 * 1024)}
        frame = json.dumps({"jsonrpc": "2.0", "id": request,
                            "result": {"stopReason": stop_reason, **usage}})
        read_end, write_end = os.pipe()
        self.terminal_exit_gate = write_end  # Closed by process exit, not by the fixture.
        with os.fdopen(read_end, "rb") as gate:
            subprocess.Popen([sys.executable, "-c",
                "import socket, sys; s = socket.create_connection(('127.0.0.1', int(sys.argv[1])), 20); "
                "s.settimeout(25); sys.stdin.buffer.read(); "
                "assert s.recv(1) == b'g'; print(sys.argv[2], flush=True); s.recv(1)",
                str(self.script["holdStdoutOnPromptExit"]), frame[128:]], stdin=gate, stdout=sys.stdout)
        print(frame[:128], end="", flush=True)

    def __init__(self, script):
        self.script = script
        self.sessions = {}
        self.efforts = {}
        self.active = {}
        self.setter_on_cancel = None
        self.permissions = {}
        self.serial = 0
        self.initialized = False
        self.lifetime = None
        self.steers = 0
        self.held_steer = None
        self.session_state = {}

    def forward(self, session, params):
        # As claude-agent-acp: nothing unless session/new or session/load asked for it.
        if self.session_state[session]:
            emit(method="_claude/sdkMessage", params={"sessionId": session, **params})

    def declarations(self, session):
        values = options(self.sessions[session])
        if self.script.get("selectionWitness") or self.script.get("changeSelection"):
            values.append({"id": "effort", "name": "Effort", "category": "thought_level", "type": "select",
                           "currentValue": self.efforts.get(session, "low"),
                           "options": [{"value": key, "name": key} for key in ("low", "high")]})
        return values

    def advance(self, session):
        request, steps = self.active[session]
        usage = {}
        stop_reason = "end_turn"
        for step in steps:
            if "stop_reason" in step:
                stop_reason = step["stop_reason"]
            elif "finish_usage" in step:
                usage = {"usage": step["finish_usage"]}
            elif "update" in step:
                update(session, step["update"])
            elif "sdk_message" in step:
                self.forward(session, step["sdk_message"])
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
                if port := self.script.get("holdStdoutOnPromptExit"):
                    self.hold_stdout(port)
                sys.exit(37)
            elif "prompt_error" in step:
                body = step["prompt_error"]
                del self.active[session]
                error(request, body["code"], body.get("message", "Agent error"), body.get("data"))
                return
            else:  # quiet: leave the prompt pending while stdin continues to be serviced
                if (path := self.script.get("lifetimeWitness")) and self.lifetime is None:
                    self.lifetime = open(path, "wb", buffering=0)
                if path := self.script.get("quietWitness"):
                    with open(path, "w", encoding="ascii") as stream:
                        print(request, file=stream)
                return
        del self.active[session]
        if self.script.get("changeSelection") and self.sessions[session] == "fake-large":
            self.sessions[session] = "fake-small"
            update(session, {"sessionUpdate": "config_option_update", "configOptions": self.declarations(session)})
        if self.script.get("longTerminalReply"):
            self.split_terminal(request, stop_reason, usage)
        else:
            result(request, stopReason=stop_reason, **usage)

    def cancel(self, session):
        if self.setter_on_cancel is not None:
            request, order = self.setter_on_cancel
            self.setter_on_cancel = None
            update(session, {"sessionUpdate": "agent_message_chunk",
                             "content": {"type": "text", "text": "late after Stop"}})
            for boundary in order:
                if boundary == "reply":
                    result(request, configOptions=self.declarations(session))
                else:
                    self.finish_autonomous(session)
        if task_id := self.script.get("cycleEndsOnCancel"):
            update(session, {"sessionUpdate": "async_task_state_update", "asyncTaskId": task_id,
                             "state": "cancelled"})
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
            if self.held_steer is not None:
                # The steer reply was held back until the cancellation: it arrives before the prompt's own reply.
                result(self.held_steer, outcome="injected")
                self.held_steer = None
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

    def after_prompt(self, session, text):
        # Frames the agent writes on its own after the prompt result, e.g. a
        # background task ending and the cycle that follows. The pipe holds them.
        for index, step in enumerate(self.script.get("afterPrompt", {}).get(text, [])):
            if "update" in step:
                update(session, step["update"])
            elif "sdk_message" in step:
                self.forward(session, step["sdk_message"])
            else:
                emit(id=f"after-permission-{index}", method="session/request_permission",
                     params={**step["permission"], "sessionId": session})

    def finish_autonomous(self, session):
        update(session, {"sessionUpdate": "async_task_state_update", "asyncTaskId": "autonomous-fixture",
                         "state": "completed"})

    def handle(self, frame):
        method = frame.get("method")
        request = frame.get("id")
        params = frame.get("params", {})
        session = params.get("sessionId")
        if method is None:
            if isinstance(request, str) and request.startswith("after-permission-"):
                audit({"after_permission": frame.get("result", {}).get("outcome", {}).get("outcome")})
            elif request == "autonomous-permission":
                assert frame["result"]["outcome"]["outcome"] == "cancelled"
                audit({"refused_request": request})
                if port := self.script.get("holdStdoutAfterRefusal"):
                    self.hold_stdout(port)
                sys.exit(0)
            elif request == "joined-permission":
                assert frame["result"]["outcome"]["outcome"] == "cancelled"
                audit({"joined_permission_answered": True})
                joined_session, = self.active
                self.advance(joined_session)
                self.finish_autonomous(joined_session)
            else:
                self.permission_reply(frame)
        elif method == "session/cancel":
            self.cancel(session)
        elif "id" not in frame:
            return
        elif method == "initialize":
            if self.script.get("quietInitialize") is True:
                print("initialize received", file=sys.stderr, flush=True)
                return
            if "exitDuringInitialize" in self.script:
                sys.exit(self.script["exitDuringInitialize"])
            if self.script.get("refuseInitialize"):
                error(request, -32603, "Initialize refused")
                return
            self.initialized = True
            if self.script.get("autonomousAfterPrompt"):
                assert params["protocolVersion"] == 1
                air = params["clientCapabilities"]["_meta"]["jetbrains"]["air"]
                assert air["version"] == 1 and "asyncTasks" in air["capabilities"]
            capabilities = {"loadSession": self.script.get("loadSession", True), "sessionCapabilities": {"delete": {}}}
            if self.script.get("systemPrompt"):
                capabilities["sessionCapabilities"]["systemPrompt"] = {}
            if "authStatus" in self.script:
                capabilities["auth"] = {"status": {}}
            extra = {}
            if self.script.get("steering"):
                # claude-agent-acp's advertisement: top-level _meta, a sibling of agentCapabilities.
                extra["_meta"] = {"steering": {"supported": True}}
            result(request, protocolVersion=self.script.get("protocolVersion", 1), agentCapabilities=capabilities,
                   agentInfo={"name": "shellboy-fake-agent", "version": "1"}, authMethods=[], **extra)
            if "exitAfterInitialize" in self.script:
                sys.exit(self.script["exitAfterInitialize"])
        elif not self.initialized:
            error(request, -32600, "Initialize first")
        elif method == "auth/status":
            if "authStatus" not in self.script:
                raise AssertionError("auth/status not advertised")
            if self.script.get("quietAuthStatus"):
                print("auth/status received", file=sys.stderr, flush=True)
                return
            result(request, **self.script["authStatus"])
        elif method == "session/new":
            if self.script.get("auditSessions"):
                audit({"new_system_prompt": params.get("systemPrompt")})
            self.serial += 1
            session = "s" * (900 * 1024) if self.script.get("blockCleanupWrite") else f"fake-session-{self.serial}"
            if store := self.script.get("sessionStore"):
                # ACP v1 session/new returns a unique ID; a persisted session stays
                # loadable from any later process, as a real resumable agent's does.
                session = f"fake-session-{uuid.uuid4().hex}"
                with open(store, "a", encoding="utf-8") as stream:
                    print(session, file=stream)
                audit({"new_session": session, "thread": os.environ.get(THREAD_ENV)})
            self.sessions[session] = "fake-small"
            self.session_state[session] = wants_session_state(params)
            result(request, sessionId="" if self.script.get("emptyNewSession") else session, configOptions=self.declarations(session))
            if "exitAfterNew" in self.script:
                sys.exit(self.script["exitAfterNew"])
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
            audit({"load_session": session, "thread": os.environ.get(THREAD_ENV),
                   "system_prompt": "systemPrompt" in params})
            if self.script.get("ambiguousLoad"):
                error(request, -32603, "Query closed before response received")
            elif not session or (session not in self.sessions and session != self.script.get("savedSessionId")
                                 and session not in stored_sessions(self.script)):
                # ACP v1 "Unknown sessions": -32002 naming the requested ID.
                error(request, -32002, "Resource not found", {"sessionId": session})
            elif session in self.active:
                error(request, -32602, "Session has an active prompt")
            else:
                self.sessions.setdefault(session, "fake-small")
                self.session_state[session] = wants_session_state(params)
                for content in self.script.get("replay", []):
                    update(session, content)
                result(request, configOptions=self.declarations(session))
        elif method == "session/set_config_option":
            config = params.get("configId")
            value = params.get("value")
            if config == "model" and value == "fake-full" and self.script.get("acceptFullModel"):
                value = "fake-large"
            offered = session in self.sessions and any(
                declaration["id"] == config and any(item["value"] == value for item in declaration["options"])
                for declaration in self.declarations(session)
            )
            if not offered:
                error(request, -32602, "Unknown session or option")
            elif session in self.active:
                error(request, -32602, "Session has an active prompt")
            elif config == "model" and value == "fake-large" and self.script.get("refuseSelection"):
                if self.script.get("toolBeforeSelectionRefusal"):
                    update(session, {"sessionUpdate": "async_task_spawned", "asyncTaskId": "setter-cycle",
                                     "taskType": "turn"})
                    update(session, {"sessionUpdate": "tool_call", "toolCallId": "flush",
                                     "title": "Flush witness", "status": "pending"})
                    update(session, {"sessionUpdate": "async_task_state_update", "asyncTaskId": "setter-cycle",
                                     "state": "completed"})
                error(request, self.script.get("selectionErrorCode", -32602), "Selection refused")
            elif config == "model" and value == "fake-large" and self.script.get("substituteSelection"):
                result(request, configOptions=self.declarations(session))
            else:
                model_changed = config == "model" and self.sessions[session] != value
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
                if model_changed and value == "fake-large" and self.script.get("cycleDuringSetter"):
                    update(session, {"sessionUpdate": "async_task_spawned", "asyncTaskId": "autonomous-fixture",
                                     "taskType": "turn"})
                    update(session, {"sessionUpdate": "agent_message_chunk",
                                     "content": {"type": "text", "text": "during setter"}})
                    if order := self.script.get("setterBoundariesOnCancel"):
                        self.setter_on_cancel = request, order
                        return
                    result(request, configOptions=self.declarations(session))
                    self.finish_autonomous(session)
                    return
                result(request, configOptions=self.declarations(session))
        elif method == "_session/steering":
            # claude-agent-acp's `_session/steering`: {sessionId, prompt, _meta}.
            steering = self.script["steering"]
            text = "".join(block["text"] for block in params.get("prompt", []))
            audit({"steer": text, "meta": params.get("_meta")})
            self.steers += 1
            if steering.get("replyAfterCancel"):
                self.held_steer = request
                return
            outcome = steering["outcomes"][self.steers - 1]
            if outcome == "error":
                error(request, -32603, "Steer failed")
            elif session not in self.active or outcome == "promptRequired":
                result(request, outcome="promptRequired", reason="noRunningTurn")
            else:
                result(request, outcome=outcome)
                update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": f"took {text}"}})
            if self.steers == steering.get("finishAfter") and session in self.active:
                prompt, _ = self.active.pop(session)
                result(prompt, stopReason="end_turn")
        elif method == "session/prompt":
            if session not in self.sessions or session in self.active:
                error(request, -32602, "Unknown or busy session")
                return
            blocks = params.get("prompt", [])
            if any(block.get("type") != "text" for block in blocks):
                error(request, -32602, "Expected text prompt")
                return
            text = "".join(block["text"] for block in blocks)
            if self.script.get("auditSessions"):
                audit({"prompt_text": text})
            if gate_path := self.script.get("replyReminderGate"):
                is_reminder = any(
                    part.startswith("Shellboy event v1: ")
                    and json.loads(part.removeprefix("Shellboy event v1: ")).get("kind") == "reply_reminder"
                    for part in text.split("\n\n")
                )
                if is_reminder:
                    with open(gate_path, "rb", buffering=0) as gate:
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
            if self.script.get("mergeAutonomousPrompt") == text:
                emit(id="joined-permission", method="session/request_permission", params={
                    "sessionId": session,
                    "toolCall": {"toolCallId": "joined-tool", "title": "Fixture permission"},
                    "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}],
                })
                return
            self.advance(session)
            if self.script.get("autonomousAfterPrompt") == text:
                update(session, {"sessionUpdate": "async_task_spawned", "asyncTaskId": "autonomous-fixture",
                                 "taskType": "turn", "description": "not a Turn update"})
                if not self.script.get("mergeAutonomousPrompt"):
                    burst(session, 1)
                    emit(id="autonomous-permission", method="session/request_permission", params={"sessionId": session})
            if session not in self.active:
                self.after_prompt(session, text)
            if self.script.get("exitAfterPrompt") == text:
                audit({"exit_after_prompt": text})
                if not self.script.get("longTerminalReply") and (port := self.script.get("holdStdoutOnPromptExit")):
                    self.hold_stdout(port)
                sys.exit(0)
        else:
            error(request, -32601, "Unknown method")


def stored_sessions(script):
    store = script.get("sessionStore")
    if not store or not Path(store).exists():
        return set()
    return set(Path(store).read_text(encoding="utf-8").split())


def audit(entry):
    if path := os.environ.get(AUDIT_ENV):
        path = Path(path)
        if path.is_dir():
            path = path / f"{os.getpid()}.jsonl"
            entry = dict(entry, observed_ns=time.monotonic_ns(),
                         pid=os.getpid())
        with path.open("a", encoding="utf-8") as stream:
            print(json.dumps(entry), file=stream)


if __name__ == "__main__":
    script = read_script(os.environ[SCRIPT_ENV])
    if script.get("environmentWitness"):
        audit({"environmentWitness": {
            "firstPresent": "TEST_REMOVE_FIRST" in os.environ,
            "secondPresent": "TEST_REMOVE_SECOND" in os.environ,
            "otherIntact": os.environ.get("TEST_KEEP") == "fixture",
        }})
    agent = Agent(script)
    for line in sys.stdin.buffer:
        try:
            frame = json.loads(line)
        except ValueError:
            error(None, -32700, "Invalid JSON")
            continue
        record = {"method": frame.get("method")}
        if record["method"] == "session/new" and (joins := script.get("joinWitness")):
            record["joined"] = sorted(int(path.name) for path in Path(joins).iterdir())
        audit(record)
        agent.handle(frame)
    audit({"eof": True})
    sys.exit(script.get("exitCode", 0))
