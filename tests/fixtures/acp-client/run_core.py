"""Offline smoke test; pass exact locally built Core and Services binaries."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile


def smoke(core, handler, root):
    fixture = Path(__file__).resolve().parent
    audit = root / "audit.jsonl"
    script = root / "fake.json"
    witness = root / "prompt-active"
    os.mkfifo(witness)
    scenario = json.loads((fixture / "scenario.json").read_text())
    scenario["matchPromptParagraph"] = True
    scenario["quietWitness"] = str(witness)
    script.write_text(json.dumps(scenario))
    argv = [str(handler), "--shellboy", str(core), "--", sys.executable, "-c",
            "import os,runpy,sys; assert 'SHELLBOY_AGENT_HANDLER_TOKEN' not in os.environ; "
            "assert 'SHELLBOY_ORIGIN_TOKEN' not in os.environ; "
            "os.environ['SHELLBOY_FAKE_ACP_SCRIPT']=sys.argv[2]; "
            "os.environ['SHELLBOY_FAKE_ACP_AUDIT']=sys.argv[3]; "
            "runpy.run_path(sys.argv[1],run_name='__main__')",
            str(fixture / "fake_agent.py"), str(script), str(audit)]
    handler_log = root / "handler.stderr"
    argv = [sys.executable, "-c",
            "import os,sys; fd=os.open(sys.argv[1],os.O_WRONLY|os.O_CREAT|os.O_APPEND,0o600); "
            "os.dup2(fd,2); os.execv(sys.argv[2],sys.argv[2:])", str(handler_log), *argv]
    config = root / "config.toml"
    config.write_text("default_connection='fixture'\n[connections.fixture]\nkind='agent'\n"
                      f"handler.command={json.dumps(argv)}\n")
    env = dict(PATH=os.defpath, HOME=str(root), TMPDIR=str(root))
    base = [str(core), "--data-dir", str(root / "data")]
    with (root / "owner.stderr").open("w+") as stderr, subprocess.Popen(
        [*base, "--config", str(config), "serve"], env=env, cwd=root, stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=stderr, bufsize=0,
    ) as owner:
        def call(*args):
            result = subprocess.run([*base, *args], env=env, cwd=root, text=True,
                                    capture_output=True, timeout=15)
            assert result.returncode == 0, (args, result.stdout, result.stderr)
            reply = json.loads(result.stdout)
            assert reply["ok"], reply
            return reply["result"]

        try:
            assert select.select([owner.stdout], [], [], 10)[0], "No owner ready event"
            ready = json.loads(owner.stdout.readline())
            if ready["event"] == "starting":
                assert select.select([owner.stdout], [], [], 10)[0], "No owner ready event"
                ready = json.loads(owner.stdout.readline())
            assert ready["event"] == "ready", ready
            report = call("connection", "test", "--connection", "fixture")
            assert report["protocol_supported"], report
            assert report["capabilities"]["resume"], report
            assert not report["capabilities"]["cwd_change"], report
            assert "session/" not in audit.read_text(), "Stage one must not open a session"
            for _ in range(2):
                thread = call("thread", "create")["thread_id"]
                for _ in range(2):
                    run = call("message", "send", "--thread", thread, "--text", "identity")["run_id"]
                    wait = call("wait", "--timeout-ms", "8000", "--conditions-json",
                                json.dumps([dict(type="run_ended", run_id=run)]))
                    assert wait["status"] == "satisfied", wait
                    history = call("history", "list", "--thread", thread, "--run", run)
                    assert any(row["kind"] == "assistant_response" and row.get("excerpt") == thread
                               for row in history["items"]), history
            methods = [json.loads(line).get("method") for line in audit.read_text().splitlines()]
            assert methods.count("session/new") == 2 and "session/load" not in methods, methods
            with os.fdopen(os.open(witness, os.O_RDWR), "rb", buffering=0) as signal:
                run = call("message", "send", "--thread", thread, "--text", "quiet")["run_id"]
                assert select.select([signal], [], [], 10)[0], "Fake ACP prompt did not start"
                assert signal.readline() == b"prompt active\n"
                call("run", "stop", "--run", run)
                wait = call("wait", "--timeout-ms", "8000", "--conditions-json",
                            json.dumps([dict(type="run_ended", run_id=run)]))
                assert wait["status"] == "satisfied", wait
            assert any(json.loads(line).get("method") == "session/cancel"
                       for line in audit.read_text().splitlines()), "ACP did not receive cancellation"
            call("shutdown")
            assert owner.wait(timeout=10) == 0
        finally:
            if owner.poll() is None:
                owner.terminate()
                try:
                    owner.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    owner.kill()
                    owner.wait()
            if handler_log.exists() and (log := handler_log.read_text()):
                print(log, file=sys.stderr)
            stderr.seek(0)
            if diagnostic := stderr.read():
                print(diagnostic, file=sys.stderr)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="shellboy-acp-relay-", dir="/tmp") as tmp:
        smoke(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve(), Path(tmp))
