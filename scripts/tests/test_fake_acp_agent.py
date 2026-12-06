"""Exercise the offline fake agent over its public stdio boundary."""
import json
import os
from pathlib import Path
import subprocess
import sys
import unittest

FIXTURE = Path(__file__).resolve().parents[2] / "tests" / "fixtures" / "acp-client"
SESSION = "fake-session-1"


def request(id_, method, **params):
    return {"id": id_, "method": method, "params": params}


def prompt(id_, text, session=SESSION):
    return request(id_, "session/prompt", sessionId=session, prompt=[{"type": "text", "text": text}])


class FakeAgentTests(unittest.TestCase):
    def run_agent(self, frames, thread="fixture-thread"):
        env = {**os.environ, "SHELLBOY_FAKE_ACP_SCRIPT": str(FIXTURE / "scenario.json"),
               "SHELLBOY_THREAD_ID": thread}
        inputs = [request(0, "initialize", protocolVersion=1, clientCapabilities={}), *frames]
        process = subprocess.run(
            [sys.executable, str(FIXTURE / "fake_agent.py")],
            input="".join(json.dumps({"jsonrpc": "2.0", **frame}) + "\n" for frame in inputs),
            capture_output=True, text=True, env=env, timeout=10, check=True,
        )
        return [json.loads(line) for line in process.stdout.splitlines()]

    def test_wire_updates_pause_at_permission_and_resume_after_selection(self):
        frames = self.run_agent([
            request(1, "session/new", cwd=str(FIXTURE), mcpServers=[]),
            request(2, "session/set_config_option", sessionId=SESSION, configId="model", value="fake-large"),
            prompt(3, "scripted"),
            request(4, "session/new", cwd=str(FIXTURE), mcpServers=[]),
            {"id": "fake-permission-2", "result": {"outcome": {"outcome": "selected", "optionId": "allow"}}},
        ])
        self.assertEqual(frames[0]["result"]["protocolVersion"], 1)
        self.assertTrue(frames[0]["result"]["agentCapabilities"]["loadSession"])
        self.assertEqual(frames[1]["result"]["sessionId"], SESSION)
        model = frames[1]["result"]["configOptions"][0]
        self.assertEqual((model["category"], model["currentValue"]), ("model", "fake-small"))
        self.assertEqual(frames[2]["result"]["configOptions"][0]["currentValue"], "fake-large")
        self.assertEqual(frames[6]["method"], "session/request_permission")
        self.assertEqual(frames[6]["params"]["toolCall"]["toolCallId"], "fixture-call")
        self.assertEqual(frames[7]["id"], 4)  # stdin still works before permission is answered
        updates = [f["params"]["update"] for f in frames if f.get("method") == "session/update"]
        self.assertEqual([u["sessionUpdate"] for u in updates],
                         ["plan", "agent_message_chunk", "tool_call", "tool_call_update", "agent_message_chunk"])
        self.assertEqual(updates[2]["toolCallId"], updates[3]["toolCallId"])
        self.assertEqual(frames[-1]["result"]["stopReason"], "end_turn")

    def test_quiet_is_silent_until_cancel_and_next_prompt_sees_process_identity(self):
        for thread in ("fixture-A", "fixture-B"):
            with self.subTest(thread=thread):
                frames = self.run_agent([
                    request(1, "session/new", cwd=str(FIXTURE), mcpServers=[]),
                    prompt(2, "quiet"),
                    request(3, "session/new", cwd=str(FIXTURE), mcpServers=[]),
                    {"method": "session/cancel", "params": {"sessionId": SESSION}},
                    prompt(4, "identity"),
                ], thread)
                self.assertEqual([f.get("id") for f in frames], [0, 1, 3, 2, None, 4])
                self.assertEqual(frames[3]["result"], {"stopReason": "cancelled"})
                self.assertEqual(frames[4]["params"]["update"]["content"]["text"], thread)
                self.assertEqual(frames[5]["result"], {"stopReason": "end_turn"})

    def test_load_replays_saved_updates_before_responding(self):
        session = "saved-fixture-session"
        frames = self.run_agent([
            request(1, "session/load", sessionId=session, cwd=str(FIXTURE), mcpServers=[]),
            request(2, "session/load", sessionId="not-saved", cwd=str(FIXTURE), mcpServers=[]),
        ])
        self.assertEqual([f.get("id") for f in frames], [0, None, None, 1, 2])
        self.assertEqual([(f["params"]["sessionId"], f["params"]["update"]["content"]["text"])
                          for f in frames[1:3]], [(session, "Old question"), (session, "Old answer")])
        self.assertEqual(frames[3]["result"]["configOptions"][0]["category"], "model")
        self.assertIn("error", frames[4])
