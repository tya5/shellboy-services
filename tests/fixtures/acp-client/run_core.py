"""Offline smoke test; build Services with --features acp-smoke-witness."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile
import time
import uuid


def await_line(stream):
    assert select.select([stream], [], [], 10)[0], "Fixture event did not arrive"
    return stream.readline()


@contextmanager
def fixture_pipe(path):
    if not path.exists():
        os.mkfifo(path)
    with os.fdopen(os.open(path, os.O_RDWR), "r+b", buffering=0) as stream:
        yield stream


@contextmanager
def running_owner(root, base, config, env):
    with (root / "owner.stderr").open("w+") as stderr, subprocess.Popen(
        [*base, "--config", str(config), "serve"], env=env, cwd=root,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=stderr, bufsize=0,
    ) as owner:
        try:
            ready = json.loads(await_line(owner.stdout))
            if ready["event"] == "starting":
                ready = json.loads(await_line(owner.stdout))
            assert ready["event"] == "ready", ready
            yield owner, ready["instance_id"]
        finally:
            if owner.poll() is None:
                owner.terminate()
                try:
                    owner.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    owner.kill()
                    owner.wait()
            stderr.seek(0)
            if diagnostic := stderr.read():
                print(diagnostic, file=sys.stderr)


def launch_probe(core, protocol):
    operation = str(uuid.uuid4())
    request = dict(protocol_version=protocol, operation_id=operation,
                   command="agent.process.issue", args=dict(
                       handler=dict(connection=os.environ["SHELLBOY_AGENT_CONNECTION"],
                                    token=os.environ["SHELLBOY_AGENT_HANDLER_TOKEN"]),
                       attempt_id=str(uuid.uuid4()), launch_id=str(uuid.uuid4())))
    relay = subprocess.run([core, "handler", "connect"], input=json.dumps(request)+"\n",
                           text=True, capture_output=True, timeout=10)
    reply = json.loads(relay.stdout)
    error = reply.get("error") or {}
    assert relay.returncode == 0 and not reply["ok"] and error.get("code") == "invalid_state"
    assert reply["operation_id"].partition(":")[2] == operation


def smoke(core, handler, root):
    fixture = Path(__file__).resolve().parent
    audit = root / "agent-audit"
    audit.mkdir()
    joins = root / "child-joins"
    joins.mkdir()
    script = root / "fake.json"
    witness = root / "prompt-active"
    cancel_seen = root / "cancel-seen"
    cancel_release = root / "cancel-release"
    scenario = json.loads((fixture / "scenario.json").read_text())
    scenario["joinWitness"] = str(joins)
    scenario["matchPromptParagraph"] = True
    scenario["quietWitness"] = str(witness)
    scenario["observeCancel"] = True
    scenario["cancelGate"] = dict(seen=str(cancel_seen), release=str(cancel_release))
    # Unique session IDs that any later process can load, as a resumable agent's.
    scenario["sessionStore"] = str(root / "agent-sessions")
    scenario["loadSession"] = False
    scenario["prompts"].update({
        "usage reported": [{"thread_identity": True}, {"finish_usage": dict(
            inputTokens=17, outputTokens=5, cachedReadTokens=0, cachedWriteTokens=3,
            totalTokens=25, cost={"amount": 90, "currency": "USD"},
        )}],
        "usage partial": [{"thread_identity": True}, {"finish_usage": dict(inputTokens=2**63, outputTokens=2, cachedReadTokens=0)}],
        "usage unreported": [{"thread_identity": True}, {"update": dict(
            sessionUpdate="usage_update", used=1000, size=10000,
        )}],
    })
    script.write_text(json.dumps(scenario))
    argv = [str(handler), "--shellboy", str(core), "--", sys.executable, "-c",
            "import os,runpy,sys; assert 'SHELLBOY_AGENT_HANDLER_TOKEN' not in os.environ; "
            "keys=['SHELLBOY_'+k for k in ('INSTANCE_ID','THREAD_ID','RUN_ID','TURN_ID','EXECUTION_ID','ORIGIN_TOKEN','DATA_DIR')]; "
            "assert all(os.environ.get(k) for k in keys) if 'SHELLBOY_THREAD_ID' in os.environ else not any(k in os.environ for k in keys); "
            "os.environ['SHELLBOY_FAKE_ACP_SCRIPT']=sys.argv[2]; "
            "os.environ['SHELLBOY_FAKE_ACP_AUDIT']=sys.argv[3]; "
            "runpy.run_path(sys.argv[4])['start'](sys.argv[5], sys.argv[6]); "
            "runpy.run_path(sys.argv[1],run_name='__main__')",
            str(fixture / "fake_agent.py"), str(script), str(audit),
            str(fixture / "origin_peer.py"), str(root), str(core)]
    handler_log = root / "handler.stderr"
    # The Core under test names its own protocol number; the smoke never holds one.
    protocol = json.loads(subprocess.run([str(core), "protocol", "schema"], text=True, check=True,
                                         capture_output=True, timeout=30).stdout)["protocol_version"]
    argv = [sys.executable, "-c",
            "import os,runpy,sys; fd=os.open(sys.argv[1],os.O_WRONLY|os.O_CREAT|os.O_APPEND,0o600); "
            "os.dup2(fd,2); runpy.run_path(sys.argv[2])['launch_probe'](sys.argv[3],int(sys.argv[4])); "
            "os.environ['SHELLBOY_TEST_ACP_JOIN_DIR']=sys.argv[5]; "
            "os.execv(sys.argv[6],sys.argv[6:])", str(handler_log), __file__, str(core), str(protocol),
            str(joins), *argv]
    config = root / "config.toml"
    config.write_text("default_connection='fixture'\n[connections.fixture]\nkind='agent'\n"
                      f"handler.command={json.dumps(argv)}\n")
    env = dict(PATH=os.defpath, HOME=str(root), TMPDIR=str(root))
    base = [str(core), "--data-dir", str(root / "data")]
    def call(*args, refusal=None):
        result = subprocess.run([*base, *args], env=env, cwd=root, text=True,
                                capture_output=True, timeout=15)
        reply = json.loads(result.stdout)
        if refusal is not None:
            assert result.returncode != 0 and not reply["ok"], reply
            details = reply["error"]["details"]
            assert (details["reason"], details["capability"], details["connection"]) == (
                refusal, "cwd_change", "fixture"), reply
            return None
        assert result.returncode == 0, (args, result.stdout, result.stderr)
        assert reply["ok"], reply
        return reply["result"]

    def wait_for_run(run, timeout=8000):
        return call("wait", "--timeout-ms", str(timeout), "--conditions-json",
                    json.dumps([dict(type="run_ended", run_id=run)]))

    def send(thread, text):
        return call("message", "send", "--thread", thread, "--text", text)["run_id"]

    def history(thread, run):
        return call("history", "list", "--thread", thread, "--run", run)["items"]

    def completed_prompt(thread, prompt="identity"):
        run = send(thread, prompt)
        wait = wait_for_run(run)
        assert wait["status"] == "satisfied", wait
        rows = history(thread, run)
        answers = [row for row in rows if row["kind"] == "assistant_response"]
        assert len(answers) == 1 and answers[0]["excerpt"] == thread, rows
        return run, answers[0]

    def check_usage(thread):
        for prompt, input_tokens, output_tokens, cached_tokens in (
            ("usage reported", 20, 5, 0),
            ("usage partial", None, 2, 0),
            ("usage unreported", None, None, None),
        ):
            run, answer = completed_prompt(thread, prompt)
            attempt = answer["provenance"]["attempt_id"]
            saved = call("usage", "get", "--attempt", attempt)
            assert (saved["attempt_id"], saved["thread_id"], saved["run_id"]) == (attempt, thread, run), saved
            usage = saved["usage"]
            assert usage.get("input_tokens") == input_tokens, saved
            assert usage.get("output_tokens") == output_tokens, saved
            assert (usage.get("input_tokens_details") or {}).get("cached_tokens") == cached_tokens, saved

    def audit_rows():
        return sorted((json.loads(line) for path in audit.glob("*.jsonl")
                       for line in path.read_text().splitlines()), key=lambda row: row["observed_ns"])

    def saved_session(thread):
        """The last session opened for the Thread: the one Core saved."""
        return [row["new_session"] for row in audit_rows() if "new_session" in row
                and row.get("thread") == thread][-1]

    try:
        with running_owner(root, base, config, env) as (owner, original_instance):
            first = call("thread", "create")["thread_id"]
            other_cwd = root / "other"
            other_cwd.mkdir()
            edit = ("thread", "set", "--thread", first, "--cwd", str(other_cwd))
            call(*edit, refusal="agent_capabilities_unknown")
            for advertised in (False, True):
                scenario["loadSession"] = advertised
                if advertised:
                    scenario["authStatus"] = {"state":"authenticated", "accounts":[{"active":True, "label":"Fixture Route"}]}
                script.write_text(json.dumps(scenario))
                report = call("connection", "test", "--connection", "fixture")
                assert report["protocol_supported"], report
                if advertised:
                    assert report["auth"] == "signed_in" and report["auth_label"] == "Fixture Route", report
                else:
                    assert report["auth"] == "unknown" and "auth_label" not in report, report
                capabilities = report["capabilities"]
                assert capabilities["resume"] is advertised and not capabilities["cwd_change"], report
                assert "mid_turn_input" not in capabilities, report
                assert capabilities["model_options"] and capabilities["models"] == [dict(value="fake-small", name="Fake Small"), dict(value="fake-large", name="Fake Large")], report
            del scenario["authStatus"]
            script.write_text(json.dumps(scenario))
            catalog = [row for row in audit_rows() if (row.get("method") or "").startswith("session/")]
            assert [row["method"] for row in catalog] == ["session/new", "session/delete"] * 2, catalog

            call(*edit, refusal="agent_capability_unsupported")
            start = len(audit_rows())
            for _ in range(2):
                report = call("connection", "test", "--connection", "fixture", "--try-reply")
                assert report == dict(stage="reply", disposition="reported", received_reply=True), report
            check_methods = [row.get("method") for row in audit_rows()[start:]]
            assert check_methods.count("session/new") == 2 and check_methods.count("session/prompt") == 2, check_methods
            assert "session/load" not in check_methods, check_methods
            scenario["loadSession"] = False
            script.write_text(json.dumps(scenario))
            for thread in (first, call("thread", "create")["thread_id"]):
                completed_prompt(thread)
                completed_prompt(thread)
            methods = [row.get("method") for row in audit_rows()[start:]]
            # Core #721: a process that declared no loadSession is kept between
            # Turns, so each Thread runs one process for both prompts. The 4
            # session/new and 4 initialize are the two checks plus two Threads.
            assert methods.count("session/new") == 4 and methods.count("initialize") == 4, methods
            assert methods.count("session/prompt") == 6 and "session/load" not in methods, methods

            check_usage(first)

            def await_steer(count):
                deadline = time.monotonic() + 15
                while sum("steer" in row for row in audit_rows()) < count:
                    assert time.monotonic() < deadline, "The agent never received the steer"
                    time.sleep(0.05)
                return [row for row in audit_rows() if "steer" in row]

            def turn_ids(thread, run):
                return {row["context"]["turn_id"] for row in history(thread, run) if "turn_id" in row.get("context", {})}

            def steering_turn(outcome, held_text):
                """A held message sent while a quiet Turn runs; the agent answers the steer with `outcome`."""
                scenario["steering"] = dict(outcomes=[outcome], finishAfter=1)
                script.write_text(json.dumps(scenario))
                steered_thread = call("thread", "create")["thread_id"]
                steers = sum("steer" in row for row in audit_rows())
                with fixture_pipe(witness) as active:
                    run = send(steered_thread, "quiet")
                    assert int(await_line(active)) > 0
                    held = call("message", "send", "--thread", steered_thread, "--text", held_text)
                    steer = await_steer(steers + 1)[-1]
                    assert held_text in steer["steer"], steer
                    assert steer["meta"] == {"steering": {"idleBehavior": "promptRequired"}}, steer
                    wait = wait_for_run(run)
                    assert wait["status"] == "satisfied", wait
                del scenario["steering"]
                script.write_text(json.dumps(scenario))
                return steered_thread, run, held, call("message", "get", "--message", held["message_id"])

            # Core #730 end to end: the agent advertises steering, a message sent mid-Turn is
            # offered on the attempt wait, steered, and acknowledged, so it joins the running Turn.
            steered_thread, run, held, joined = steering_turn("injected", "steer more")
            assert held["delivery_status"] == "held", held
            # The message joined the running Turn: applied there, no Turn of its own.
            turns = turn_ids(steered_thread, run)
            assert (joined["delivery_status"], joined["assignment"]) == ("applied", "existing_turn"), joined
            assert len(turns) == 1 and joined["turn_id"] in turns, (joined, turns)

            # An agent that cannot take it now (`promptRequired`) never has it acknowledged: the
            # message stays held and starts the next Turn, with its text as that Turn's prompt.
            steered_thread, run, held, started = steering_turn("promptRequired", "identity")
            assert (started["delivery_status"], started["assignment"]) == ("applied", "new_turn"), started
            answers = [row for row in history(steered_thread, run) if row["kind"] == "assistant_response"]
            assert [row["excerpt"] for row in answers] == [steered_thread], answers
            assert held["delivery_status"] == "held" and len(turn_ids(steered_thread, run)) == 2, held
            assert started["turn_id"] in turn_ids(steered_thread, run), started

            scenario["changeSelection"] = True
            script.write_text(json.dumps(scenario))
            selected = call("thread", "create", "--model", "fake-large", "--effort", "high")["thread_id"]
            run, answer = completed_prompt(selected)
            attempt = answer["provenance"]["attempt_id"]
            items = call("status", "--run", run, "--all")["items"]
            rows = [row for row in items if row["kind"] == "attempt" and row["id"] == attempt]
            assert len(rows) == 1, items
            assert rows[0]["attempt_model"] == "fake-large", rows
            selection = rows[0]["reported_selection"]
            assert selection["model"] == "fake-small", rows
            assert selection["model_name"] == "Fake Small", rows
            assert selection["effort"] == "high", rows
            del scenario["changeSelection"]
            script.write_text(json.dumps(scenario))


            def stop_quiet(stopped_thread):
                """Stops a quiet prompt; Core then retires the Thread's slot."""
                with (fixture_pipe(witness) as active, fixture_pipe(cancel_seen) as seen,
                      fixture_pipe(cancel_release) as release):
                    run = send(stopped_thread, "quiet")
                    request = int(await_line(active))
                    call("run", "stop", "--run", run)
                    assert int(await_line(seen)) == request, "Cancel did not reach the exact active prompt"
                    pending = wait_for_run(run, timeout=0)
                    assert pending["status"] == "timeout", pending
                    release.write(b"settle\n")
                    wait = wait_for_run(run)
                    assert wait["status"] == "satisfied", wait
                    assert not any(row["kind"] == "assistant_response" for row in history(stopped_thread, run))

            for cancelled_thread in (thread, call("thread", "create")["thread_id"]):
                prefix = len(audit_rows())
                stop_quiet(cancelled_thread)
                completed_prompt(cancelled_thread)
                rows = audit_rows()[prefix:]
                assert not any(row.get("method") == "session/load" for row in rows), rows
                # Core #721: the first Turn of a retained process runs without a
                # new session. An explicit stop retires the slot, so only the
                # replacement Turn opens a new process.
                cancelled_pid, = [row["pid"] for row in rows if row.get("method") == "session/cancel"]
                replacement = [row for row in rows if row.get("method") == "session/new"][-1]
                assert cancelled_pid != replacement["pid"], rows
                assert cancelled_pid in replacement["joined"], rows
                assert any(row.get("eof") and row["pid"] == cancelled_pid for row in rows), rows
            # Delivery commits with the first Turn. The reminder's issuing
            # attempt must let the replacement child reply to that open duty.
            scenario["loadSession"] = True
            script.write_text(json.dumps(scenario))
            continuity = call("thread", "create")["thread_id"]
            completed_prompt(continuity)
            def fresh_notice_ids():
                destination = root / "continuity.jsonl"
                call("thread", "export", "--thread", continuity, "--out", str(destination))
                nodes = [json.loads(line).get("node", {}) for line in destination.read_text().splitlines()]
                return {node["id"] for node in nodes if node.get("payload_json")
                        and json.loads(node["payload_json"]).get("kind") == "agent_session_started_fresh"}
            first_use = fresh_notice_ids()
            assert len(first_use) == 1, "Every fresh start records one notice"
            # Core #721, no connection test: the slot recorded resumable by this
            # process's own report, so the next Turn gets a new process and loads.
            first_pid = [row["pid"] for row in audit_rows() if row.get("new_session")
                         and row.get("thread") == continuity][-1]
            prefix = len(audit_rows())
            completed_prompt(continuity)
            loading = audit_rows()[prefix:]
            assert loaded(loading, saved_session(continuity), continuity), loading
            assert not any(row.get("method") == "session/new" for row in loading), loading
            load_pid, = {row["pid"] for row in loading if row.get("method") == "session/prompt"}
            assert load_pid != first_pid, loading
            assert fresh_notice_ids() == first_use
            scenario["loadSession"] = False
            script.write_text(json.dumps(scenario))
            prefix = len(audit_rows())
            fresh_run, fresh_answer = completed_prompt(continuity)
            replacement = audit_rows()[prefix:]
            assert any(row.get("method") == "session/new" for row in replacement), replacement
            assert not any("load_session" in row for row in replacement), replacement
            scenario["loadSession"] = True
            script.write_text(json.dumps(scenario))
            rows = history(continuity, fresh_run)
            fresh_ids = fresh_notice_ids()
            handoff = [i for i, row in enumerate(rows) if row["node_id"] in fresh_ids - first_use]
            # The session append precedes the first prompt, so its notice precedes the answer.
            assert len(handoff) == 1 and handoff[0] < rows.index(fresh_answer), rows
            # The handoff process declared no loadSession, so Core keeps it: the
            # next Turn is a plain prompt on the same process.
            handoff_pid = [row["pid"] for row in replacement if row.get("method") == "session/new"][-1]
            prefix = len(audit_rows())
            completed_prompt(continuity)
            kept = audit_rows()[prefix:]
            assert [row.get("method") for row in kept] == ["session/prompt"] and kept[0]["pid"] == handoff_pid, kept
            # A stop retires the slot; the next Turn loads in a new process that advertises it.
            stop_quiet(continuity)
            prefix = len(audit_rows())
            completed_prompt(continuity)
            resumed = audit_rows()[prefix:]
            assert loaded(resumed, saved_session(continuity), continuity), resumed
            assert not any(row.get("method") == "session/new" for row in resumed), resumed
            assert fresh_notice_ids() == fresh_ids

            # A load failure that is not a typed not-found for this ID is ambiguous.
            load_failure = {"start_failed": {"step": "load_session", "cause": {"agent_error": {"code": -32603}}}}
            scenario["ambiguousLoad"] = True
            script.write_text(json.dumps(scenario))
            prefix = len(audit_rows())
            cursor = call("events", "wait", "--thread", continuity, "--text", "--timeout-ms", "0")["change_cursor"]
            failed_run = send(continuity, "identity")
            deadline = time.monotonic() + 15
            while True:
                remaining_ms = int((deadline - time.monotonic()) * 1000)
                assert remaining_ms > 0, "No committed saved-session load failure"
                page = call("events", "wait", "--thread", continuity, "--change-cursor", cursor,
                            "--text", "--timeout-ms", str(min(5000, remaining_ms)))
                cursor = page["change_cursor"]
                for end in page.get("attempt_ends", []):
                    if end.get("agent_failure_reason") == load_failure:
                        attempt = call("usage", "get", "--attempt", end["attempt_id"])
                        if attempt["run_id"] == failed_run:
                            break
                else:
                    continue
                break
            failed = call("run", "get", "--run", failed_run)["context"]["recovery_reason"]
            assert failed["details"]["agent_failure_reason"] == load_failure, failed
            assert not any(row["kind"] == "assistant_response" for row in history(continuity, failed_run))
            assert fresh_notice_ids() == fresh_ids
            rows = audit_rows()[prefix:]
            assert loaded(rows, saved_session(continuity), continuity), rows
            assert not any(row.get("method") in ("session/new", "session/prompt") for row in rows), rows
            del scenario["ambiguousLoad"]

            reminder_path = root / "reply-reminder-gate"
            scenario["replyReminderGate"] = str(reminder_path)
            script.write_text(json.dumps(scenario))
            call("connection", "test", "--connection", "fixture")
            origin_thread = call("thread", "create")["thread_id"]
            marker = root / "origin-probe"
            marker.write_text(origin_thread)
            with fixture_pipe(reminder_path) as reminder_gate, socket.socket(socket.AF_UNIX) as probe:
                probe.settimeout(10)
                probe.bind(str(root / "origin.sock"))
                probe.listen(2)
                grant = call("message", "ask", "--thread", origin_thread, "--text", "identity")
                message, run = grant["message_id"], grant["run_id"]
                first_child, _ = probe.accept()
                with first_child, first_child.makefile("rb", buffering=0) as previous:
                    delivery = call("wait", "--timeout-ms", "8000", "--conditions-json",
                                    json.dumps([dict(type="message_delivered", message_id=message)]))
                    assert delivery["status"] == "satisfied", delivery
                    channel, _ = probe.accept()
                    with channel, channel.makefile("rwb", buffering=0) as peer:
                        assert await_line(previous) == b"", "Previous ACP child still alive"
                        assert call("message", "get", "--message", message)["reply"]["state"] == "pending"
                        peer.write(json.dumps(message).encode() + b"\n")
                        receipt = json.loads(await_line(peer))
                        assert receipt["ok"], receipt
                        assert call("message", "get", "--message", message)["reply"]["state"] == "replied"
                        reminder_gate.write(b"settle\n")
                        settled = wait_for_run(run)
                        assert settled["status"] == "satisfied", settled
            marker.unlink()
            del scenario["replyReminderGate"]
            call("shutdown")
            assert owner.wait(timeout=10) == 0

        old_audit_size = len(audit_rows())
        lifetime = root / "fake-lifetime"
        os.mkfifo(lifetime)
        scenario["lifetimeWitness"] = str(lifetime)
        script.write_text(json.dumps(scenario))
        with running_owner(root, base, config, env) as (owner, replacement_instance):
            assert replacement_instance != original_instance
            completed_prompt(thread)
            rows = audit_rows()[old_audit_size:]
            assert loaded(rows, saved_session(thread), thread), rows
            assert not any(row.get("method") == "session/new" for row in rows), rows
            with (fixture_pipe(witness) as active,
                  os.fdopen(os.open(lifetime, os.O_RDONLY | os.O_NONBLOCK), "rb", buffering=0)
                  as peer_lifetime):
                interrupted = send(thread, "quiet")
                assert int(await_line(active)) > 0
                # The fake agent has opened the writer and stays quiet until Core acts.
                assert not select.select([peer_lifetime], [], [], 0)[0]
                owner.kill()
                assert owner.wait(timeout=10) < 0
                assert await_line(peer_lifetime) == b"", "Old fake peer survived owner death"

        records_before_restart = audit_rows()
        scenario["loadSession"] = False
        script.write_text(json.dumps(scenario))
        with running_owner(root, base, config, env) as (owner, recovered_instance):
            assert recovered_instance not in (original_instance, replacement_instance)
            recovery = call("run", "get", "--run", interrupted)
            assert recovery["run_id"] == interrupted and recovery["state"] == "stopped", recovery
            assert recovery["context"]["stop_reason"] == "previous_instance_interrupted", recovery
            assert recovery["context"]["recovery_reason"]["result_uncertain"], recovery
            assert not any(row["kind"] == "assistant_response" for row in history(thread, interrupted))
            assert audit_rows() == records_before_restart, "Restart implicitly launched or replayed ACP"

            # A no-load agent hands off to a new session when Core has a saved one.
            call(*edit, refusal="agent_capabilities_unknown")
            report = call("connection", "test", "--connection", "fixture")
            assert report["protocol_supported"] and not report["capabilities"]["resume"], report
            prefix = len(audit_rows())
            completed_prompt(first)
            attempted = audit_rows()[prefix:]
            methods = [row.get("method") for row in attempted]
            assert methods.count("session/new") == 1 and methods.count("session/prompt") == 1, attempted
            assert "session/load" not in methods, attempted
            call("shutdown")
            assert owner.wait(timeout=10) == 0
    finally:
        if sys.exc_info()[0] and handler_log.exists() and (log := handler_log.read_text()):
            print(log, file=sys.stderr)


def loaded(rows, session, thread):
    """A load of the saved session, never carrying the instructions again."""
    return any(row.get("load_session") == session and row.get("thread") == thread
               and row.get("system_prompt") is False for row in rows)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="shellboy-acp-relay-", dir="/tmp") as tmp:
        smoke(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(tmp))
