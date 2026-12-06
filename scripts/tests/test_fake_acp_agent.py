"""Exercise the offline fake agent over its public stdio boundary."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
from queue import Empty, Queue
import subprocess
import sys
from threading import Thread
from time import monotonic
import unittest

FIXTURE = Path(__file__).resolve().parents[2] / "tests" / "fixtures" / "acp-client"
WATCHDOG_SECONDS = 10


class Peer:
    def __init__(self, process):
        self.process = process
        self.incoming = Queue()
        self.frames = []
        self.deadline = monotonic() + WATCHDOG_SECONDS
        self.reader = Thread(target=self.read)
        self.reader.start()

    def read(self):
        try:
            for line in self.process.stdout:
                self.incoming.put(json.loads(line))
        except (ValueError, OSError) as exc:
            self.incoming.put(exc)
        finally:
            self.incoming.put(None)

    def send(self, **frame):
        self.process.stdin.write(json.dumps({"jsonrpc": "2.0", **frame}) + "\n")
        self.process.stdin.flush()

    def request(self, request_id, method, **params):
        self.send(id=request_id, method=method, params=params)

    def receive(self, matches):
        while True:
            try:
                frame = self.incoming.get(timeout=max(0, self.deadline - monotonic()))
            except Empty:
                raise AssertionError("Watchdog expired waiting for fake-agent frame") from None
            if frame is None:
                raise AssertionError("Fake agent closed stdout before expected frame")
            if isinstance(frame, Exception):
                raise frame
            self.frames.append(frame)
            if matches(frame):
                return frame

    def response(self, request_id):
        return self.receive(lambda f: f.get("id") == request_id and "method" not in f)

    def updates(self, session):
        return [f["params"]["update"] for f in self.frames
                if f.get("method") == "session/update" and f["params"]["sessionId"] == session]

    def new_session(self, request_id):
        self.request(request_id, "session/new", cwd=str(FIXTURE), mcpServers=[])
        return self.response(request_id)["result"]

    def prompt(self, request_id, session, text):
        self.request(request_id, "session/prompt", sessionId=session,
                     prompt=[{"type": "text", "text": text}])


class FakeAgentTests(unittest.TestCase):
    @contextmanager
    def agent(self, thread="fixture-thread"):
        env = {**os.environ, "SHELLBOY_FAKE_ACP_SCRIPT": str(FIXTURE / "scenario.json"),
               "SHELLBOY_THREAD_ID": thread}
        with subprocess.Popen([sys.executable, str(FIXTURE / "fake_agent.py")],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              text=True, encoding="utf-8", env=env) as process:
            peer = Peer(process)
            try:
                peer.request(0, "initialize", protocolVersion=1, clientCapabilities={})
                init = peer.response(0)["result"]
                self.assertEqual(init["protocolVersion"], 1)
                self.assertTrue(init["agentCapabilities"]["loadSession"])
                yield peer
            finally:
                process.stdin.close()
                try:
                    process.wait(timeout=WATCHDOG_SECONDS)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise
                finally:
                    peer.reader.join()
            self.assertEqual(process.returncode, 0)

    def test_wire_updates_pause_at_permission_and_resume_after_selection(self):
        with self.agent() as peer:
            created = peer.new_session(1)
            session = created["sessionId"]
            model = created["configOptions"][0]
            self.assertEqual((model["category"], model["currentValue"]), ("model", "fake-small"))
            peer.request(2, "session/set_config_option", sessionId=session, configId="model", value="fake-large")
            self.assertEqual(peer.response(2)["result"]["configOptions"][0]["currentValue"], "fake-large")
            peer.prompt(3, session, "scripted")
            permission = peer.receive(lambda f: f.get("method") == "session/request_permission"
                                      and f["params"]["sessionId"] == session)
            call_id = permission["params"]["toolCall"]["toolCallId"]
            option = next(opt for opt in permission["params"]["options"] if opt["kind"] == "allow_once")

            self.assertNotEqual(peer.new_session(4)["sessionId"], session)
            self.assertFalse(any(f.get("id") == 3 for f in peer.frames))
            self.assertFalse(any(u.get("toolCallId") == call_id and u.get("status") == "completed"
                                 for u in peer.updates(session)))
            peer.send(id=permission["id"], result={"outcome": {"outcome": "selected", "optionId": option["optionId"]}})
            self.assertEqual(peer.response(3)["result"]["stopReason"], "end_turn")

            updates = peer.updates(session)
            self.assertTrue(any(u["sessionUpdate"] == "plan" for u in updates))
            self.assertEqual("".join(u["content"]["text"] for u in updates
                                     if u["sessionUpdate"] == "agent_message_chunk"), "First last")
            self.assertEqual([(u["sessionUpdate"], u["status"]) for u in updates if u.get("toolCallId") == call_id],
                             [("tool_call", "pending"), ("tool_call_update", "completed")])

    def test_quiet_is_silent_until_cancel_and_next_prompt_sees_process_identity(self):
        for thread in ("fixture-A", "fixture-B"):
            with self.subTest(thread=thread), self.agent(thread) as peer:
                session = peer.new_session(1)["sessionId"]
                peer.prompt(2, session, "quiet")
                self.assertNotEqual(peer.new_session(3)["sessionId"], session)
                self.assertFalse(any(f.get("id") == 2 for f in peer.frames))
                peer.send(method="session/cancel", params={"sessionId": session})
                self.assertEqual(peer.response(2)["result"], {"stopReason": "cancelled"})
                self.assertFalse(peer.updates(session))
                peer.prompt(4, session, "identity")
                self.assertEqual(peer.response(4)["result"], {"stopReason": "end_turn"})
                self.assertEqual([u["content"]["text"] for u in peer.updates(session)
                                  if u["sessionUpdate"] == "agent_message_chunk"], [thread])

    def test_load_replays_saved_updates_before_responding(self):
        with self.agent() as peer:
            session = json.loads((FIXTURE / "scenario.json").read_text(encoding="utf-8"))["savedSessionId"]
            peer.request(1, "session/load", sessionId=session, cwd=str(FIXTURE), mcpServers=[])
            loaded = peer.response(1)["result"]
            self.assertEqual([(u["sessionUpdate"], u["content"]["text"]) for u in peer.updates(session)],
                             [("user_message_chunk", "Old question"), ("agent_message_chunk", "Old answer")])
            self.assertEqual(loaded["configOptions"][0]["category"], "model")
            peer.request(2, "session/load", sessionId="not-saved", cwd=str(FIXTURE), mcpServers=[])
            self.assertIn("error", peer.response(2))
